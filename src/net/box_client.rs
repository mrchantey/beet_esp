//! On-device tests of the proxy box (`src/bin/proxy-box.rs`), run on a second
//! board whose `box-client` secrets join the box's access point.
//!
//! [`BoxClientPlugin`] joins the test app to the box and keeps its time from
//! the box's SNTP; the tests then check that the box hands out an address and
//! no route, that the client's clock follows the box's, that an HTTPS page
//! arrives through the proxy with the credential, that the proxy refuses
//! without it, that it tunnels only to the hosts the box allows, and that no
//! other way off the network exists.
//!
//! The box runs with the tests' hosts, which `main.bsx`'s `box_client` entity
//! declares and the hosts below must match: [`PUBLIC_HOST`] by name and
//! [`WILDCARD_DOMAIN`] by a `*.` rule.
//!
//! ```sh
//! beet board/secrets/box-test/execute      # on the box: the tests' hosts
//! beet board/secrets/box-client/execute    # this board joins the box
//! cargo test -p beet_esp --lib --features box_client
//! ```
//!
//! Every socket future runs on the embassy executor ([`on_embassy`]), whose
//! timers a test future, polled by the bevy runner, cannot register with.

use super::WifiPlugin;
use super::tcp::EmbassyTcpDialer;
use crate::esp32_utils::async_bridge::spawn_driver;
use crate::esp32_utils::clock::ClockPlugin;
use crate::esp32_utils::flash_secrets::BoardSecrets;
use crate::utils::random::EspRng;
use alloc::sync::Arc;
use beet::prelude::*;
use core::net::Ipv4Addr;
use embassy_executor::Spawner;
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::once_lock::OnceLock;
use embassy_sync::signal::Signal;
use embedded_tls::Aes128GcmSha256;
use embedded_tls::TlsConfig;
use embedded_tls::TlsConnection;
use embedded_tls::TlsContext;
use embedded_tls::TlsError;
use embedded_tls::UnsecureProvider;

/// Joins the test app to the box: its station from the board's secrets, its
/// clock from the box's SNTP.
pub(crate) struct BoxClientPlugin;

impl Plugin for BoxClientPlugin {
	fn build(&self, app: &mut App) {
		app.add_plugins((
			WifiPlugin::default(),
			ClockPlugin::new(BOX_ADDRESS_LITERAL),
		))
		.add_systems(PostStartup, stash_network);
	}
}

/// The box's address, as [`AccessPoint::default`](super::AccessPoint) serves it.
const BOX_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);
const BOX_ADDRESS_LITERAL: &str = "192.168.4.1";
/// A public HTTPS host the box allows by name, which the tunnel fetches from.
const PUBLIC_HOST: &str = "example.com";
/// A public domain the box allows every name below by a `*.` rule, but not
/// itself, and a name below it.
const WILDCARD_DOMAIN: &str = "example.org";
const BELOW_WILDCARD: &str = "www.example.org";
/// A public HTTPS host the box allows by no rule.
const UNDECLARED_HOST: &str = "example.net";
/// A public address, dialed directly to prove there is no route to it.
const PUBLIC_ADDRESS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
/// The build date the clock must pass once synced: earlier is the boot
/// default of a board that never synced.
const BUILD_DATE_UNIX_SECS: u64 = 1_780_272_000;
/// The board secrets naming the proxy's user.
const PROXY_USERNAME: &str = "PROXY_USERNAME";
const PROXY_PASSWORD: &str = "PROXY_PASSWORD";

/// The station and the executor the tests run their sockets on, stashed once
/// the station is up.
struct Network {
	spawner: Spawner,
	stack: Stack<'static>,
	username: SmolStr,
	password: SecretValue,
}

// SAFETY: the test binary runs on one core, its bevy runner and every test
// future polled inside the single embassy task that ticks the app, so the
// network is never touched from two threads.
unsafe impl Send for Network {}
unsafe impl Sync for Network {}

static NETWORK: OnceLock<Network> = OnceLock::new();

/// Stash the station and the proxy credential, after `start_wifi`.
fn stash_network(world: &mut World) {
	let secrets = world.resource::<BoardSecrets>();
	let (username, password) = match (
		secrets.read_now(PROXY_USERNAME),
		secrets.read_now(PROXY_PASSWORD),
	) {
		(Ok(username), Ok(password)) => (username, password),
		(Err(err), _) | (_, Err(err)) => {
			world.handle_command_error::<BoxClientPlugin>(err);
			return;
		}
	};
	let network = Network {
		spawner: *world.non_send::<Spawner>(),
		stack: *world.non_send::<Stack<'static>>(),
		username: username.expose().into(),
		password,
	};
	if NETWORK.init(network).is_err() {
		world.handle_command_error::<BoxClientPlugin>(bevyhow!(
			"the box client's network was already stashed"
		));
	}
}

/// Run `func`'s future on the embassy executor, once the station has an
/// address, and await its output.
async fn on_embassy<T, Fut>(
	func: impl 'static + FnOnce(&'static Network) -> Fut,
) -> T
where
	T: 'static + Send,
	Fut: 'static + Future<Output = T>,
{
	let network = NETWORK.get().await;
	let done = Arc::new(Signal::<CriticalSectionRawMutex, T>::new());
	let sender = done.clone();
	spawn_driver(network.spawner, async move {
		network.stack.wait_config_up().await;
		sender.signal(func(network).await);
	});
	done.wait().await
}

/// A dialer through the box's proxy, as `password`.
fn proxy_dialer(
	network: &Network,
	password: SecretValue,
) -> ProxyDialer<EmbassyTcpDialer> {
	ProxyDialer::new(
		EmbassyTcpDialer::new(network.spawner, network.stack),
		ConnectTarget::parse(&format!("{BOX_ADDRESS}:{DEFAULT_PROXY_PORT}"))
			.unwrap(),
		network.username.clone(),
		password,
	)
}

/// GET `/` from [`PUBLIC_HOST`] over TLS through the proxy, returning the
/// response's status line.
async fn fetch_through_proxy(
	network: &Network,
	password: SecretValue,
) -> Result<String> {
	let stream = proxy_dialer(network, password)
		.dial(PUBLIC_HOST, 443)
		.await?;
	let mut read_buf = alloc::vec![0u8; 16640];
	let mut write_buf = alloc::vec![0u8; 4096];
	let mut tls = TlsConnection::<_, Aes128GcmSha256>::new(
		IoStream(stream),
		&mut read_buf,
		&mut write_buf,
	);
	// the tunnel is what is under test, not the host's certificate
	let config = TlsConfig::new().with_server_name(PUBLIC_HOST);
	tls.open(TlsContext::new(
		&config,
		UnsecureProvider::new::<Aes128GcmSha256>(EspRng),
	))
	.await
	.map_err(|err| bevyhow!("TLS handshake failed: {err:?}"))?;
	let request = format!(
		"GET / HTTP/1.1\r\nHost: {PUBLIC_HOST}\r\nConnection: close\r\n\r\n"
	);
	embedded_io_async::Write::write_all(&mut tls, request.as_bytes())
		.await
		.map_err(|err| bevyhow!("TLS write failed: {err:?}"))?;
	embedded_io_async::Write::flush(&mut tls)
		.await
		.map_err(|err| bevyhow!("TLS flush failed: {err:?}"))?;
	// read to the server's close, which the tunnel must pass on, keeping the
	// head for the status line
	let mut head = alloc::vec![0u8; 64];
	let mut len = 0;
	let mut chunk = alloc::vec![0u8; 1024];
	loop {
		let read =
			match embedded_io_async::Read::read(&mut tls, &mut chunk).await {
				Ok(0) | Err(TlsError::ConnectionClosed) => break,
				Ok(read) => read,
				Err(err) => bevybail!("TLS read failed: {err:?}"),
			};
		let keep = read.min(head.len() - len);
		head[len..len + keep].copy_from_slice(&chunk[..keep]);
		len += keep;
	}
	let line = head[..len]
		.split(|byte| *byte == b'\r')
		.next()
		.unwrap_or_default();
	String::from_utf8_lossy(line).into_owned().xok()
}

/// A beet [`ByteStream`] as the `embedded-io-async` transport embedded-tls
/// reads and writes.
struct IoStream<S>(S);

impl<S> embedded_io_async::ErrorType for IoStream<S> {
	type Error = embedded_io_async::ErrorKind;
}

impl<S: ByteStream> embedded_io_async::Read for IoStream<S> {
	async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
		self.0
			.read(buf)
			.await
			.map_err(|_| embedded_io_async::ErrorKind::Other)
	}
}

impl<S: ByteStream> embedded_io_async::Write for IoStream<S> {
	async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
		self.0
			.write(buf)
			.await
			.map_err(|_| embedded_io_async::ErrorKind::Other)
	}

	async fn flush(&mut self) -> Result<(), Self::Error> {
		self.0
			.flush()
			.await
			.map_err(|_| embedded_io_async::ErrorKind::Other)
	}
}

#[beet::test(timeout_ms = 180_000)]
async fn gets_an_address_and_no_route() {
	let config = on_embassy(|network| async move { network.stack.config_v4() })
		.await
		.unwrap();
	config.address.address().octets()[..3]
		.to_vec()
		.xpect_eq(alloc::vec![192, 168, 4]);
	config.gateway.xpect_none();
	config.dns_servers.len().xpect_eq(0);
}

#[beet::test(timeout_ms = 180_000)]
async fn keeps_time_from_the_box() {
	loop {
		if let Ok(now) = time_ext::try_now()
			&& now.as_secs() > BUILD_DATE_UNIX_SECS
		{
			return;
		}
		time_ext::sleep_millis(500).await;
	}
}

#[beet::test(timeout_ms = 180_000)]
async fn fetches_https_through_the_proxy() -> Result {
	on_embassy(|network| {
		fetch_through_proxy(network, network.password.clone())
	})
	.await?
	.xpect_starts_with("HTTP/1.1 200");
	Ok(())
}

#[beet::test(timeout_ms = 180_000)]
async fn refuses_without_the_credential() {
	on_embassy(|network| async move {
		proxy_dialer(network, SecretValue::new("not the password"))
			.dial(PUBLIC_HOST, 443)
			.await
			.map(|_| ())
	})
	.await
	.unwrap_err()
	.to_string()
	.xpect_contains("refused the credential");
}

#[beet::test(timeout_ms = 180_000)]
async fn refuses_a_port_but_443() {
	on_embassy(|network| async move {
		proxy_dialer(network, network.password.clone())
			.dial(PUBLIC_HOST, 80)
			.await
			.map(|_| ())
	})
	.await
	.unwrap_err()
	.to_string()
	.xpect_contains("CONNECT example.com:80: 403");
}

/// Open a tunnel to `host`'s port 443 through the proxy with the credential,
/// closing it at once.
async fn tunnel_to(host: &'static str) -> Result {
	on_embassy(move |network| async move {
		proxy_dialer(network, network.password.clone())
			.dial(host, 443)
			.await
			.map(|_| ())
	})
	.await
}

#[beet::test(timeout_ms = 180_000)]
async fn refuses_an_undeclared_host() {
	tunnel_to(UNDECLARED_HOST)
		.await
		.unwrap_err()
		.to_string()
		.xpect_contains("CONNECT example.net:443: 403");
}

#[beet::test(timeout_ms = 180_000)]
async fn admits_below_a_wildcard() { tunnel_to(BELOW_WILDCARD).await.unwrap(); }

#[beet::test(timeout_ms = 180_000)]
async fn refuses_a_wildcard_parent() {
	tunnel_to(WILDCARD_DOMAIN)
		.await
		.unwrap_err()
		.to_string()
		.xpect_contains("CONNECT example.org:443: 403");
}

#[beet::test(timeout_ms = 180_000)]
async fn reaches_nothing_else() {
	on_embassy(|network| async move {
		let dialer = EmbassyTcpDialer::new(network.spawner, network.stack)
			.with_timeout(Some(embassy_time::Duration::from_secs(10)));
		// no route off the box's network but the proxy
		let direct = dialer.dial(&PUBLIC_ADDRESS.to_string(), 443).await;
		// and nothing listening on the box but the proxy
		let mut box_ports = Vec::new();
		for port in [22, 53, 80, 443, 8080] {
			box_ports.push(dialer.dial(&BOX_ADDRESS.to_string(), port).await);
		}
		(direct.is_err(), box_ports.iter().all(Result::is_err))
	})
	.await
	.xpect_eq((true, true));
}
