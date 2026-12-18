//! beet's [`ByteStream`], [`StreamListener`] and [`StreamDialer`] over `embassy-net`.
//!
//! The esp half of beet's tcp seam: a protocol owning its own connections,
//! ie beet's forward proxy, runs unchanged over these as over `async-io`
//! natively. Each socket owns its buffers on the heap (PSRAM), allocated per
//! connection, so memory follows the connections open rather than a static
//! pool's worst case.
//!
//! A dropped stream that has not finished closing lingers on a task of its
//! own until its FIN or RST is on the wire, since `embassy-net` forgets a
//! socket the moment it drops, unsent bytes and all.

use crate::esp32_utils::async_bridge::try_spawn_driver;
use beet::prelude::*;
use core::future::Future;
use core::future::poll_fn;
use core::net::IpAddr;
use core::net::SocketAddr;
use core::pin::pin;
use core::task::Poll;
use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_net::IpAddress;
use embassy_net::IpEndpoint;
use embassy_net::IpListenEndpoint;
use embassy_net::Stack;
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::State;
use embassy_net::tcp::TcpSocket;
use embassy_time::Duration;
use embassy_time::Timer;

/// Socket buffer lengths, each way, for the streams one listener or dialer
/// opens.
#[derive(Debug, Clone, Copy)]
pub struct TcpBuffers {
	/// Bytes the stack holds for the application to read, the advertised
	/// receive window.
	pub rx: usize,
	/// Bytes the stack holds until the peer acknowledges them.
	pub tx: usize,
}

impl Default for TcpBuffers {
	/// 4 KiB each way.
	fn default() -> Self { Self { rx: 4096, tx: 4096 } }
}

/// Listens for TCP connections on one address of one `embassy-net` stack.
///
/// Each [`accept`](TcpListener::accept) opens a listening socket of its own,
/// so a pool of accept loops serves connections side by side; smoltcp keeps
/// no backlog, so a connection arriving while none listens is refused.
#[derive(Clone, Copy)]
pub struct EmbassyTcpListener {
	spawner: Spawner,
	stack: Stack<'static>,
	endpoint: IpListenEndpoint,
	buffers: TcpBuffers,
	timeout: Option<Duration>,
}

impl EmbassyTcpListener {
	/// Listen on `port` at `addr` of `stack`, every address when `None`, a
	/// dropped stream lingering on a task `spawner` spawns.
	pub fn new(
		spawner: Spawner,
		stack: Stack<'static>,
		addr: Option<core::net::Ipv4Addr>,
		port: u16,
	) -> Self {
		Self {
			spawner,
			stack,
			endpoint: IpListenEndpoint {
				addr: addr.map(IpAddress::Ipv4),
				port,
			},
			buffers: default(),
			timeout: Some(Duration::from_secs(60)),
		}
	}

	/// Open each accepted stream with `buffers`.
	pub fn with_buffers(mut self, buffers: TcpBuffers) -> Self {
		self.buffers = buffers;
		self
	}

	/// Drop an accepted connection whose peer stops answering for `timeout`,
	/// `None` never.
	pub fn with_timeout(mut self, timeout: Option<Duration>) -> Self {
		self.timeout = timeout;
		self
	}
}

impl StreamListener for EmbassyTcpListener {
	type Stream<'a> = EmbassyTcpStream;

	async fn accept(&self) -> Result<EmbassyTcpStream> {
		let mut stream = EmbassyTcpStream::new(
			self.spawner,
			self.stack,
			self.buffers,
			self.timeout,
		);
		stream
			.socket()
			.accept(self.endpoint)
			.await
			.map_err(|err| bevyhow!("tcp accept failed: {err:?}"))?;
		stream.xok()
	}

	fn local_addr(&self) -> Result<StreamAddr> {
		let IpAddress::Ipv4(ip) = self
			.endpoint
			.addr
			.ok_or_else(|| bevyhow!("listening on every address"))?;
		StreamAddr::from(SocketAddr::new(IpAddr::V4(ip), self.endpoint.port))
			.xok()
	}
}

/// Opens TCP connections on one `embassy-net` stack, resolving names with its
/// DNS client.
#[derive(Clone, Copy)]
pub struct EmbassyTcpDialer {
	spawner: Spawner,
	stack: Stack<'static>,
	buffers: TcpBuffers,
	timeout: Option<Duration>,
}

impl EmbassyTcpDialer {
	/// Dial on `stack`, a dropped stream lingering on a task `spawner`
	/// spawns.
	pub fn new(spawner: Spawner, stack: Stack<'static>) -> Self {
		Self {
			spawner,
			stack,
			buffers: default(),
			timeout: Some(Duration::from_secs(60)),
		}
	}

	/// Open each dialed stream with `buffers`.
	pub fn with_buffers(mut self, buffers: TcpBuffers) -> Self {
		self.buffers = buffers;
		self
	}

	/// Drop a dialed connection whose peer stops answering for `timeout`,
	/// `None` never.
	pub fn with_timeout(mut self, timeout: Option<Duration>) -> Self {
		self.timeout = timeout;
		self
	}

	/// The address `host` names: an IPv4 literal as is, else the stack's
	/// DNS answer.
	async fn resolve(&self, host: &str) -> Result<IpAddress> {
		if let Ok(ip) = host.parse::<IpAddr>() {
			return match ip {
				IpAddr::V4(ip) => IpAddress::Ipv4(ip).xok(),
				IpAddr::V6(_) => bevybail!("this stack has no IPv6: {host}"),
			};
		}
		self.stack
			.dns_query(host, DnsQueryType::A)
			.await
			.map_err(|err| bevyhow!("dns lookup for {host} failed: {err:?}"))?
			.first()
			.copied()
			.ok_or_else(|| bevyhow!("no address for {host}"))
	}
}

impl StreamDialer for EmbassyTcpDialer {
	type Stream<'a> = EmbassyTcpStream;

	async fn dial(&self, host: &str, port: u16) -> Result<EmbassyTcpStream> {
		let addr = self.resolve(host).await?;
		let mut stream = EmbassyTcpStream::new(
			self.spawner,
			self.stack,
			self.buffers,
			self.timeout,
		);
		stream
			.socket()
			.connect(IpEndpoint::new(addr, port))
			.await
			.map_err(|err| {
				bevyhow!("tcp connect to {host}:{port} failed: {err:?}")
			})?;
		stream.xok()
	}
}

/// A connected `embassy-net` [`TcpSocket`] owning its buffers.
pub struct EmbassyTcpStream {
	/// `None` once handed to the linger task
	inner: Option<SocketWithBuffers>,
	/// spawns the linger task when dropped unclosed
	spawner: Spawner,
}

impl EmbassyTcpStream {
	/// How long a dropped stream may linger sending its FIN or RST.
	const LINGER: Duration = Duration::from_secs(2);

	/// A closed socket on `stack` with freshly allocated `buffers`.
	fn new(
		spawner: Spawner,
		stack: Stack<'static>,
		buffers: TcpBuffers,
		timeout: Option<Duration>,
	) -> Self {
		let mut inner = SocketWithBuffers::new(stack, buffers);
		// smoltcp only times out a socket with unacknowledged data, so probe a
		// quiet one: a peer that vanished stops answering and is dropped
		inner.socket.set_timeout(timeout);
		inner
			.socket
			.set_keep_alive(timeout.map(|timeout| timeout / 2));
		Self {
			inner: Some(inner),
			spawner,
		}
	}

	fn socket(&mut self) -> &mut TcpSocket<'static> {
		&mut self.inner.as_mut().expect("present until dropped").socket
	}

	fn socket_ref(&self) -> &TcpSocket<'static> {
		&self.inner.as_ref().expect("present until dropped").socket
	}
}

impl ByteStream for EmbassyTcpStream {
	async fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
		self.socket()
			.read(buf)
			.await
			.map_err(|err| bevyhow!("tcp read failed: {err:?}"))
	}

	async fn write(&mut self, buf: &[u8]) -> Result<usize> {
		self.socket()
			.write(buf)
			.await
			.map_err(|err| bevyhow!("tcp write failed: {err:?}"))
	}

	async fn flush(&mut self) -> Result {
		self.socket()
			.flush()
			.await
			.map_err(|err| bevyhow!("tcp flush failed: {err:?}"))
	}

	// FIN after the pending bytes, then wait for the peer to acknowledge it
	async fn shutdown_write(&mut self) -> Result {
		self.socket().close();
		self.flush().await
	}

	fn peer_addr(&self) -> Result<StreamAddr> {
		let endpoint = self
			.socket_ref()
			.remote_endpoint()
			.ok_or_else(|| bevyhow!("tcp stream is not connected"))?;
		let IpAddress::Ipv4(ip) = endpoint.addr;
		StreamAddr::from(SocketAddr::new(IpAddr::V4(ip), endpoint.port)).xok()
	}

	// embassy's readiness waits for buffered bytes or room alone, never a
	// FIN, reset or timeout, so a closed direction would wait forever: ready
	// it too, its read or write then answering the close. smoltcp wakes both
	// wakers on every state change.
	async fn wait_readable(&self) {
		let socket = self.socket_ref();
		let mut ready = pin!(socket.wait_read_ready());
		poll_fn(|cx| match ready.as_mut().poll(cx) {
			Poll::Ready(()) => Poll::Ready(()),
			Poll::Pending if !socket.may_recv() => Poll::Ready(()),
			Poll::Pending => Poll::Pending,
		})
		.await
	}

	async fn wait_writable(&self) {
		let socket = self.socket_ref();
		let mut ready = pin!(socket.wait_write_ready());
		poll_fn(|cx| match ready.as_mut().poll(cx) {
			Poll::Ready(()) => Poll::Ready(()),
			Poll::Pending if !socket.may_send() => Poll::Ready(()),
			Poll::Pending => Poll::Pending,
		})
		.await
	}
}

impl Drop for EmbassyTcpStream {
	/// Hand a socket still holding a FIN or RST to send to a linger task, one
	/// the peer has closed closing in turn and an open one aborted; a closed
	/// one, or one the task pool has no room for, drops here.
	fn drop(&mut self) {
		let Some(mut inner) = self.inner.take() else {
			return;
		};
		match inner.socket.state() {
			State::Closed | State::TimeWait => return,
			// the peer has finished, so this end finishes too rather than
			// resetting a connection both sides are done with
			State::CloseWait => inner.socket.close(),
			State::Established
			| State::SynReceived
			| State::SynSent
			| State::Listen => inner.socket.abort(),
			State::FinWait1
			| State::FinWait2
			| State::Closing
			| State::LastAck => {}
		}
		try_spawn_driver(self.spawner, async move {
			select(inner.socket.flush(), Timer::after(Self::LINGER)).await;
		});
	}
}

/// A socket and the heap buffers it borrows, dropped in that order.
struct SocketWithBuffers {
	socket: TcpSocket<'static>,
	_rx: HeapBuffer,
	_tx: HeapBuffer,
}

impl SocketWithBuffers {
	fn new(stack: Stack<'static>, buffers: TcpBuffers) -> Self {
		let mut rx = HeapBuffer::new(buffers.rx);
		let mut tx = HeapBuffer::new(buffers.tx);
		// SAFETY: the buffers outlive the socket, which is declared first so
		// it drops first, and neither moves out of this struct
		let socket = TcpSocket::new(stack, unsafe { rx.borrow() }, unsafe {
			tx.borrow()
		});
		Self {
			socket,
			_rx: rx,
			_tx: tx,
		}
	}
}

/// A heap allocation a socket borrows for `'static`, freed on drop.
struct HeapBuffer(*mut [u8]);

impl HeapBuffer {
	fn new(len: usize) -> Self {
		Self(Box::into_raw(vec![0u8; len].into_boxed_slice()))
	}

	/// The buffer for the socket's lifetime.
	///
	/// ## Safety
	///
	/// The caller drops every borrow before this buffer.
	unsafe fn borrow(&mut self) -> &'static mut [u8] { unsafe { &mut *self.0 } }
}

impl Drop for HeapBuffer {
	fn drop(&mut self) {
		// SAFETY: allocated by `Box::into_raw` in `new`, freed once
		drop(unsafe { Box::from_raw(self.0) });
	}
}
