//! beet's [`HttpServer`] component on this no_std target, served over Wi-Fi.
//!
//! The standard beet pattern applies unchanged: spawn
//! `(HttpServer::new(port), CallOnReady::on_spawn(), children![dispatch])`,
//! where the dispatch host is the server's child (a bare
//! [`exchange_ext::handler`] or a [`Router::with_defaults`] over its routes).
//! Here the server is backed by the ESP32 embassy + `embassy-net` TCP stack
//! instead of `async-io`/hyper.
//!
//! The backend is installed once via [`HttpServer::set_backend`].
//! [`CallOnReady::on_spawn`] calls the server entity's `RunningSet`, which starts
//! the server's facet: it runs [`start_esp_server`] on the async layer with an
//! [`AsyncEntity`], which reads the port off the component, grabs the embassy
//! [`Stack`]/[`Spawner`] published by [`start_wifi`](super::start_wifi), spawns
//! an embassy accept loop, then holds the facet open until its shutdown signal.
//!
//! ## The embassy↔ECS split
//!
//! TCP accept/read/write runs on **embassy** (where the net stack lives, for
//! immediate wakeups). Dispatch needs **the bevy task pool** (it awaits
//! `&mut World`, which only exists inside the `BeetAsyncSyncPoint` window). The
//! two are bridged by a [`static`](SERVER_BRIDGE) [`AsyncBridge`]: the accept
//! loop hands each parsed [`Request`] across, [`drain_server_requests`]
//! dispatches it through `entity.exchange_child` in the sync window, and the
//! [`Response`] comes back on the reply slot. Awaiting the dispatch directly on
//! an embassy task would live-lock (see `async_utils`), hence the bridge.

use crate::esp32_utils::async_bridge::AsyncBridge;
use crate::esp32_utils::async_bridge::drain_to_async;
use crate::esp32_utils::async_bridge::spawn_driver;
use alloc::sync::Arc;
use beet::prelude::*;
use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::Duration;
use embassy_time::with_timeout;
use embedded_io_async::Write as _;

/// Accepted requests handed from a [`server_loop`] to the ECS, each carrying the
/// server [`Entity`] it arrived on (whose dispatch child answers it) and a reply
/// slot. Drained by [`drain_server_requests`].
static SERVER_BRIDGE: AsyncBridge<(Entity, Request), Response, 4> =
	AsyncBridge::new();

/// Plugin: install the ESP32 server backend and the drain system.
///
/// A plain `fn(&mut App)` *is* a Bevy [`Plugin`], so this is added with
/// `app.add_plugins(http_server_plugin)` (see [`WifiPlugin::build`](super::WifiPlugin),
/// under the `action` feature). The install must precede any server start so
/// the facet finds a backend; a second install would already own it, so just
/// warn.
pub(crate) fn http_server_plugin(app: &mut App) {
	if HttpServer::set_backend(start_esp_server).is_err() {
		warn!("an HTTP server backend was already installed");
	}
	app.add_systems(Update, drain_server_requests);
}

/// Stops a server's embassy accept loop, shared between the backend future (the
/// beet side) and the loop's task. A [`Signal`] is executor-agnostic, so the beet
/// side can raise it and the embassy task wakes on it.
type StopSignal = Arc<Signal<CriticalSectionRawMutex, ()>>;

/// Raises its [`StopSignal`] when dropped, so the accept loop ends however the
/// facet does: returning on the shutdown signal, or a despawn dropping the
/// backend future outright.
struct StopOnDrop(StopSignal);

impl Drop for StopOnDrop {
	fn drop(&mut self) { self.0.signal(()); }
}

/// beet's server backend hook (see [`HttpServer::set_backend`]): run on the async
/// layer with an [`AsyncEntity`], mirroring `HttpServer::start_mini`.
///
/// Reads the port off the [`HttpServer`] component and the [`ServerLimits`]
/// beside it, then spawns the accept loop on the [`Stack`] published by
/// [`start_wifi`](super::start_wifi) (plus the mDNS responder when the entity
/// carries an [`MdnsAdvertiser`]). The future then holds the server open until
/// `shutdown` resolves; ending it stops the embassy task, closing the listening
/// socket and the responder.
fn start_esp_server(
	entity: AsyncEntity,
	shutdown: OnceValueRx<()>,
) -> LocalBoxedFuture<'static, Result> {
	Box::pin(async move {
		let id = entity.id();
		// the limits are absent where a scene removed them, though a server
		// requires them
		let (port, limits) = entity
			.with(|entity: EntityWorldMut| {
				let port = entity.get::<HttpServer>()?.port;
				let limits = entity.get::<ServerLimits>().copied();
				(
					port.unwrap_or(DEFAULT_HTTP_PORT),
					limits.unwrap_or_default(),
				)
					.xsome()
			})
			.await?
			.ok_or_else(|| bevyhow!("entity {id} has no `HttpServer`"))?;

		// If the server entity also carries an `MdnsAdvertiser`, grab its hostname
		// so the accept-loop spawn can also start the mDNS responder advertising
		// `hostname.local`. `entity.get` errors when the component is absent, so a
		// plain `HttpServer` (no mDNS) just yields `None`.
		#[cfg(feature = "mdns")]
		let mdns_hostname: Option<SmolStr> = entity
			.get::<MdnsAdvertiser, SmolStr>(|mdns| mdns.hostname.clone())
			.await
			.ok();

		let stop: StopSignal = Arc::new(Signal::new());
		let _stop_on_drop = StopOnDrop(stop.clone());

		// `start_wifi` publishes the stack in `Startup`, ahead of the first sync
		// point there is to look from, so a board with none has no network and
		// never will. The accept loop spawns inside the window, on the embassy
		// thread.
		let started = entity
			.world()
			.with(move |world: &mut World| {
				let Some(stack) =
					world.get_non_send::<Stack<'static>>().copied()
				else {
					return false;
				};
				let spawner = *world.non_send::<Spawner>();
				let serve = async move {
					// One mDNS task per server entity that asked for it; it
					// owns the multicast socket and serves both responder and
					// resolver, living exactly as long as the accept loop.
					#[cfg(feature = "mdns")]
					if let Some(hostname) = mdns_hostname {
						embassy_futures::join::join(
							server_loop(stack, port, id, limits),
							super::mdns::mdns_task(stack, hostname),
						)
						.await;
						return;
					}
					server_loop(stack, port, id, limits).await
				};
				spawn_driver(spawner, async move {
					select(serve, stop.wait()).await;
					info!("HTTP server on :{} stopped", port);
				});
				true
			})
			.await;
		if !started {
			warn!("no network, so nothing is served on :{port}");
		}
		shutdown.wait().await;
		Ok(())
	})
}

/// How many sockets listen on a server's port, as many as a browser opens to
/// one host. A socket answering or closing is not listening, and a connection
/// none listens for is refused.
///
/// Together they hold 24 KB of heap, buffers included, where the M5CoreS3 had
/// 2 MB free at its tightest, loading a scene over Wi-Fi as they answered.
/// Each also holds the body it is reading, so at worst this times
/// [`max_body_bytes`](ServerLimits::max_body_bytes) beside that.
const LISTENERS: usize = 6;

/// Serve `port` for as long as it is polled, its [`LISTENERS`] each reading a
/// request of their own and answering in turn.
async fn server_loop(
	stack: Stack<'static>,
	port: u16,
	entity: Entity,
	limits: ServerLimits,
) {
	stack.wait_config_up().await;
	if let Some(cfg) = stack.config_v4() {
		info!("HTTP server: http://{}:{}", cfg.address.address(), port);
	}
	let turn = Mutex::<NoopRawMutex, ()>::new(());
	// each is boxed as it is made: they hold their buffers, and all of them
	// together would overrun the stack they are made on
	embassy_futures::join::join_array(core::array::from_fn::<_, LISTENERS, _>(
		|_| {
			Box::pin(async {
				loop {
					serve_one(stack, port, entity, &limits, &turn).await;
				}
			})
		},
	))
	.await;
}

/// Accept one connection, answer the request it sends and close it.
async fn serve_one(
	stack: Stack<'static>,
	port: u16,
	entity: Entity,
	limits: &ServerLimits,
	turn: &Mutex<NoopRawMutex, ()>,
) {
	let mut rx = [0u8; 1536];
	let mut tx = [0u8; 1536];
	let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
	socket.set_timeout(Some(Duration::from_secs(10)));

	if let Err(err) = socket.accept(port).await {
		warn!("accept failed: {:?}", err);
		return;
	}
	let answered = match read_request(&mut socket, limits.max_body_bytes).await
	{
		Ok(request) => dispatch(entity, request, limits, turn).await,
		Err(refusal) => Err(refusal),
	};
	let response = answered.unwrap_or_else(|refusal| {
		warn!("refused a request: {}", refusal);
		refusal.into()
	});
	match http_ext::serialize_http_response(response).await {
		Ok(bytes) => {
			if let Err(err) = socket.write_all(&bytes).await {
				warn!("write failed: {:?}", err);
			}
			if let Err(err) = socket.flush().await {
				warn!("flush failed: {:?}", err);
			}
		}
		Err(err) => warn!("serialize failed: {:?}", err),
	}
	socket.close();
}

/// Hand `request` to the ECS for its [`Response`], via [`SERVER_BRIDGE`]. The
/// `turn` is held while the world answers, so requests never interleave there
/// whatever [`max_in_flight`](ServerLimits::max_in_flight) allows, and never
/// while a client is waited on.
///
/// ## Errors
///
/// Errors where the turn does not come within the
/// [`dispatch_timeout`](ServerLimits::dispatch_timeout), ie a route awaiting an
/// answer of its own server.
async fn dispatch(
	entity: Entity,
	request: Request,
	limits: &ServerLimits,
	turn: &Mutex<NoopRawMutex, ()>,
) -> Result<Response, HttpError> {
	let patience =
		Duration::from_millis(limits.dispatch_timeout.as_millis() as u64);
	let _turn = with_timeout(patience, turn.lock())
		.await
		.map_err(|_| HttpError::from_status(StatusCode::SERVICE_UNAVAILABLE))?;
	SERVER_BRIDGE.call_waiting((entity, request)).await.xok()
}

/// Drain queued requests from [`SERVER_BRIDGE`] and dispatch each through its
/// server entity's dispatch child inside the bridge sync-point.
///
/// One path for every request: the server parks on its own `RunningSet` action,
/// so `exchange_child` hands each request down to the first child serving
/// `Request -> Response`, a bare [`exchange_ext::handler`] or a [`Router`]. The
/// dispatch spans the async action layer, so a request may take a few frames,
/// the same `BeetAsyncSyncPoint` machinery the behavior-tree example drives.
///
/// The drain/dispatch/reply boilerplate is the request/reply toolkit's
/// [`drain_to_async`] (the ECS-responder mirror of `run_worker`); this supplies
/// only the `worker`: route the `(entity, request)` through `exchange_child`.
fn drain_server_requests(commands: AsyncCommands) {
	drain_to_async(
		&SERVER_BRIDGE,
		commands,
		|world: AsyncWorld, (target, request)| async move {
			world.entity(target).exchange_child(request).await
		},
	);
}

/// The most a request's line and headers may take, in bytes.
const MAX_HEAD: usize = 8 * 1024;

/// Read one request whole: its head, then the body that declares, which is at
/// most `max_body` bytes as it is held whole while it is answered. A part of
/// one is never returned, as a route would take it for the whole.
///
/// ## Errors
///
/// Errors with what to answer instead of dispatching it.
async fn read_request(
	socket: &mut impl embedded_io_async::Read,
	max_body: usize,
) -> Result<Request, HttpError> {
	let malformed = |err: BevyError| HttpError::bad_request(err.to_string());
	// 1. the head, and whatever of the body came with it
	let mut head = Vec::new();
	let body_start = loop {
		head.extend(read_some(socket).await?);
		if let Some(body_start) = http_ext::find_header_end(&head) {
			break body_start;
		}
		if head.len() > MAX_HEAD {
			return Err(HttpError::from_status(
				StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
			));
		}
	};
	let mut arrived = head.split_off(body_start);
	let request = http_ext::parse_http_request(&head).map_err(malformed)?;

	// 2. the body, refused before it is read where its length says to
	let mut framing = BodyFraming::parse(&head).map_err(malformed)?;
	let mut body = Vec::new();
	loop {
		body.extend(framing.decode(arrived).map_err(malformed)?);
		let expected = framing.remaining().unwrap_or(0);
		if body.len() as u64 + expected > max_body as u64 {
			return Err(HttpError::new(
				StatusCode::CONTENT_TOO_LARGE,
				format!("a body here is at most {max_body} bytes"),
			));
		}
		if framing.is_done() {
			break;
		}
		body.reserve(expected as usize);
		arrived = read_some(socket).await?;
	}
	Ok(request.with_body(body))
}

/// The next bytes of a request, an error where the client stops before its end.
async fn read_some(
	socket: &mut impl embedded_io_async::Read,
) -> Result<Vec<u8>, HttpError> {
	let mut chunk = [0u8; 512];
	match socket.read(&mut chunk).await {
		Ok(0) => {}
		Ok(len) => return Ok(chunk[..len].to_vec()),
		Err(err) => warn!("read failed: {:?}", err),
	}
	Err(HttpError::bad_request("the request stopped before its end"))
}

#[cfg(test)]
mod test {
	use super::*;
	use crate::esp32_utils::heap_usage::HeapUsage;
	use alloc::collections::VecDeque;
	use core::cell::RefCell;
	use core::net::Ipv4Addr;
	use core::task::Context;
	use core::task::Waker;
	use embassy_futures::join::join_array;
	use embassy_futures::select::Either;
	use embassy_net::Ipv4Cidr;
	use embassy_net::StackResources;
	use embassy_net::StaticConfigV4;
	use embassy_net::driver;
	use embassy_time::Timer;

	/// A network of one board, each frame it sends its own to receive.
	#[derive(Default)]
	struct Loopback {
		frames: RefCell<VecDeque<Vec<u8>>>,
		waker: Option<Waker>,
	}

	struct Received(Vec<u8>);
	struct Sending<'a>(&'a Loopback);

	impl driver::RxToken for Received {
		fn consume<R, F: FnOnce(&mut [u8]) -> R>(mut self, func: F) -> R {
			func(&mut self.0)
		}
	}

	impl driver::TxToken for Sending<'_> {
		fn consume<R, F: FnOnce(&mut [u8]) -> R>(
			self,
			len: usize,
			func: F,
		) -> R {
			let mut frame = alloc::vec![0; len];
			let result = func(&mut frame);
			self.0.frames.borrow_mut().push_back(frame);
			if let Some(waker) = &self.0.waker {
				waker.wake_by_ref();
			}
			result
		}
	}

	impl driver::Driver for Loopback {
		type RxToken<'a> = Received;
		type TxToken<'a> = Sending<'a>;

		fn receive(
			&mut self,
			cx: &mut Context,
		) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
			self.waker = Some(cx.waker().clone());
			let frame = self.frames.borrow_mut().pop_front()?;
			Some((Received(frame), Sending(self)))
		}
		fn transmit(&mut self, cx: &mut Context) -> Option<Self::TxToken<'_>> {
			self.waker = Some(cx.waker().clone());
			Some(Sending(self))
		}
		fn link_state(&mut self, _cx: &mut Context) -> driver::LinkState {
			driver::LinkState::Up
		}
		fn capabilities(&self) -> driver::Capabilities {
			let mut capabilities = driver::Capabilities::default();
			capabilities.max_transmission_unit = 1514;
			capabilities
		}
		fn hardware_address(&self) -> driver::HardwareAddress {
			driver::HardwareAddress::Ethernet([2, 0, 0, 0, 0, 1])
		}
	}

	/// A client's end of a connection, which acknowledges what it was sent for
	/// as long as it is held, as a system does for a program done with it.
	struct Client(TcpSocket<'static>);

	impl Client {
		fn new(stack: Stack<'static>) -> Self {
			let mut socket = TcpSocket::new(
				stack,
				Box::leak(Box::new([0; 512])),
				Box::leak(Box::new([0; 512])),
			);
			socket.set_timeout(Some(Duration::from_secs(5)));
			Self(socket)
		}

		/// The status line one request is answered with, or why it had none.
		async fn status(&mut self) -> Result<String, String> {
			let Self(socket) = self;
			socket
				.connect((ADDRESS, PORT))
				.await
				.map_err(|err| format!("{err:?}"))?;
			socket
				.write_all(b"GET / HTTP/1.1\r\ncontent-length: 0\r\n\r\n")
				.await
				.map_err(|err| format!("{err:?}"))?;
			let mut answer = Vec::new();
			while http_ext::find_header_end(&answer).is_none() {
				answer.extend(
					read_some(socket).await.map_err(|err| err.to_string())?,
				);
			}
			String::from_utf8_lossy(&answer)
				.lines()
				.next()
				.unwrap_or_default()
				.to_string()
				.xok()
		}
	}

	/// Connect and say nothing for as long as it is polled.
	async fn idle(stack: Stack<'static>) {
		let mut rx = [0u8; 64];
		let mut tx = [0u8; 64];
		let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
		socket.connect((ADDRESS, PORT)).await.ok();
		core::future::pending::<()>().await;
	}

	const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
	const PORT: u16 = 8337;
	const MAX_BODY: usize = 64 * 1024;
	/// How many clients ask one after another.
	const IN_A_ROW: usize = LISTENERS * 2;
	/// Long enough for every listener to be listening.
	const SETTLED: Duration = Duration::from_millis(100);

	/// What [`answers_every_connection`]'s clients were told.
	struct Answers {
		/// Each asked as soon as the one before was answered.
		in_a_row: Vec<Result<String, String>>,
		/// As many as there are listeners, asked together.
		at_once: Vec<Result<String, String>>,
		/// Asked while every listener holds a client that says nothing.
		beyond: Result<String, String>,
		/// Whether the world ever held two requests.
		overlapped: bool,
	}

	/// A page asks for several files at once or one after another, and each
	/// connection it opens is answered, one request in the world at a time. One
	/// more than there are listeners is refused, never left waiting.
	#[beet::test]
	async fn answers_every_connection() {
		let answers = crate::device_test::on_embassy(|_| async {
			let (stack, mut runner) = embassy_net::new(
				Loopback::default(),
				embassy_net::Config::ipv4_static(StaticConfigV4 {
					address: Ipv4Cidr::new(ADDRESS, 24),
					gateway: None,
					dns_servers: Default::default(),
				}),
				// the listeners, a client for each, asking and silent, those in
				// a row, the one beyond them, and the stack's own for DNS
				Box::leak(Box::new(StackResources::<
					{ LISTENERS * 3 + IN_A_ROW + 2 },
				>::new())),
				1,
			);
			let overlapped = core::cell::Cell::new(false);
			let world_side = async {
				loop {
					let (_, reply) = SERVER_BRIDGE.recv().await.split();
					// long enough for another request to be read
					Timer::after(Duration::from_millis(20)).await;
					if let Some(other) = SERVER_BRIDGE.try_recv() {
						overlapped.set(true);
						other.split().1.send(Response::ok());
					}
					reply.send(Response::ok());
				}
			};
			let served = embassy_futures::join::join3(
				runner.run(),
				server_loop(
					stack,
					PORT,
					Entity::PLACEHOLDER,
					ServerLimits::default(),
				),
				world_side,
			);
			let held =
				|| HeapUsage::internal().used + HeapUsage::external().used;
			let unserved = held();
			let clients = async {
				stack.wait_config_up().await;
				Timer::after(SETTLED).await;
				info!(
					"{LISTENERS} listeners hold {} bytes",
					held().saturating_sub(unserved)
				);
				let mut clients =
					core::array::from_fn::<_, IN_A_ROW, _>(|_| {
						Client::new(stack)
					});
				let mut in_a_row = Vec::new();
				for client in &mut clients {
					in_a_row.push(client.status().await);
				}
				info!("in a row: {in_a_row:?}");
				Timer::after(SETTLED).await;
				let mut clients = [(); LISTENERS].map(|_| Client::new(stack));
				let at_once: Vec<_> = join_array(
					clients.each_mut().map(|client| client.status()),
				)
				.await
				.into();
				info!("at once: {at_once:?}");
				Timer::after(SETTLED).await;
				let beyond = match select(
					join_array([(); LISTENERS].map(|_| idle(stack))),
					async {
						Timer::after(SETTLED).await;
						Client::new(stack).status().await
					},
				)
				.await
				{
					Either::First(_) => Err("not held".to_string()),
					Either::Second(beyond) => beyond,
				};
				Answers {
					in_a_row,
					at_once,
					beyond,
					overlapped: overlapped.get(),
				}
			};
			match select(served, clients).await {
				Either::First(_) => unreachable!("a server never ends"),
				Either::Second(answers) => answers,
			}
		})
		.await;
		for status in answers.in_a_row.into_iter().chain(answers.at_once) {
			status.unwrap().xpect_contains("200");
		}
		answers.beyond.xpect_eq(Err("ConnectionReset".to_string()));
		answers.overlapped.xpect_false();
	}

	async fn read(raw: &[u8]) -> Result<Vec<u8>, StatusCode> {
		let mut socket = raw;
		let request = read_request(&mut socket, MAX_BODY)
			.await
			.map_err(|err| err.status_code)?;
		Ok(request.body.into_bytes().await.unwrap().to_vec())
	}

	/// A `PUT` declaring `framing`, then `sent`.
	fn request(framing: &str, sent: &[u8]) -> Vec<u8> {
		let mut raw =
			format!("PUT /blob HTTP/1.1\r\n{framing}\r\n\r\n").into_bytes();
		raw.extend_from_slice(sent);
		raw
	}

	/// `body` in chunks of `size`.
	fn chunked(body: &[u8], size: usize) -> Vec<u8> {
		let mut sent = Vec::new();
		for chunk in body.chunks(size) {
			sent.extend(format!("{:x}\r\n", chunk.len()).into_bytes());
			sent.extend_from_slice(chunk);
			sent.extend_from_slice(b"\r\n");
		}
		sent.extend_from_slice(b"0\r\n\r\n");
		request("transfer-encoding: chunked", &sent)
	}

	#[beet::test]
	async fn reads_a_body_whole() {
		for len in [0, 9, 3000, MAX_BODY] {
			let body = (0..len).map(|index| index as u8).collect::<Vec<_>>();
			let sized = request(&format!("content-length: {len}"), &body);
			(read(&sized).await == Ok(body.clone())).xpect_true();
			(read(&chunked(&body, 700)).await == Ok(body)).xpect_true();
		}
	}

	#[beet::test]
	async fn refuses_what_it_cannot_read_whole() {
		let mut cut_short = chunked(&[7; 900], 700);
		cut_short.truncate(cut_short.len() - 8);
		for (raw, status) in [
			(
				request("content-length: 9", &[7; 8]),
				StatusCode::BAD_REQUEST,
			),
			(cut_short, StatusCode::BAD_REQUEST),
			// an end that cannot be told is no empty body
			(
				request("content-length: many", b"body"),
				StatusCode::BAD_REQUEST,
			),
			(
				request(&format!("content-length: {}", MAX_BODY + 1), b""),
				StatusCode::CONTENT_TOO_LARGE,
			),
			(
				chunked(&vec![7; MAX_BODY + 1], 700),
				StatusCode::CONTENT_TOO_LARGE,
			),
			(
				vec![b'a'; MAX_HEAD + 512],
				StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
			),
		] {
			read(&raw).await.xpect_eq(Err(status));
		}
	}
}
