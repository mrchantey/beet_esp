//! Wi-Fi as an ECS-friendly mechanism, using beet's networking types.
//!
//! Like [`led`](crate::utils::led) turns the RMT peripheral into Bevy components driven
//! by an async task, this turns the ESP32 Wi-Fi station + `embassy-net` stack
//! into beet's transport-agnostic [`Request`]/[`Response`] workflow:
//!
//! - a **client** speaking beet's `Request::get(url).send().await` shape (see
//!   [`http_client`]). The ESP32 transport is registered with beet via
//!   [`Request::set_http_client`], so calling [`Request::send`] anywhere routes through
//!   the Wi-Fi stack.
//! - a **server** as beet's standard [`HttpServer`] component (see
//!   [`http_server`], gated on the `action` feature). Spawn `(HttpServer,
//!   CallOnReady::on_spawn(), children![dispatch])`, the dispatch child being an
//!   `exchange_ext::handler(..)` or a `Router::with_defaults()` over its routes,
//!   and each request is dispatched through beet's async action layer.
//!
//! - beet's **tcp seam** over `embassy-net` (see [`tcp`]), so a protocol owning
//!   its connections runs here unchanged, ie beet's forward proxy, served from
//!   an [`access_point`] and dialing on the station (see [`proxy`]).
//!
//! [`WifiPlugin`] brings the station up, runs DHCP, and shares the [`Stack`] so
//! both the client driver and any [`HttpServer`] accept loop can open sockets.
//! Its credentials are the board's secrets, never compiled in.

use crate::esp32_utils::async_bridge::spawn_driver;
use crate::esp32_utils::flash_secrets::BoardSecrets;
use beet::prelude::*;
use embassy_executor::Spawner;
use embassy_net::Ipv4Address;
use embassy_net::Ipv4Cidr;
use embassy_net::Runner;
use embassy_net::StackResources;
use embassy_net::StaticConfigV4;
use embassy_time::Duration;
use embassy_time::Timer;
use esp_hal::peripherals::WIFI;
use esp_hal::rng::Rng;
use esp_radio::wifi::Config as RadioConfig;
use esp_radio::wifi::ControllerConfig;
use esp_radio::wifi::Interface;
use esp_radio::wifi::WifiController;
use esp_radio::wifi::sta::StationConfig;

#[cfg(feature = "access_point")]
pub mod access_point;
#[cfg(all(test, feature = "box_client"))]
pub(crate) mod box_client;
pub mod http_client;
#[cfg(feature = "action")]
pub mod http_server;
#[cfg(feature = "mdns")]
pub mod mdns;
#[cfg(feature = "mdns")]
pub mod mdns_browser;
#[cfg(feature = "proxy")]
pub mod proxy;
#[cfg(feature = "sockets")]
pub mod socket_client;
pub mod tcp;
#[cfg(feature = "secure")]
pub mod tls_client;

#[cfg(feature = "access_point")]
pub use access_point::AccessPoint;
#[cfg(feature = "access_point")]
pub use access_point::AccessPointStack;
#[cfg(feature = "mdns")]
pub use mdns::MDns;
#[cfg(feature = "mdns")]
pub use mdns_browser::EmbassyUdpEndpoint;
#[cfg(feature = "mdns")]
pub use mdns_browser::EmbassyUdpSocket;
#[cfg(feature = "proxy")]
pub use proxy::EspProxyPlugin;
pub use tcp::EmbassyTcpDialer;
pub use tcp::EmbassyTcpListener;
pub use tcp::EmbassyTcpStream;
pub use tcp::TcpBuffers;

/// Brings up the Wi-Fi station and `embassy-net` stack, then shares the
/// [`Stack`] so the client and any [`HttpServer`] can open sockets.
///
/// Add it after [`Esp32Plugin`](crate::esp32_plugin::Esp32Plugin) (which exposes
/// the `WIFI` peripheral and reads the [`BoardSecrets`]). The station joins the
/// network named by the board's `WIFI_SSID` and `WIFI_PASSWORD` secrets via
/// DHCP; once up, the client driver services [`Request::send`] calls and each
/// [`HttpServer`] entity gets its own accept loop.
///
/// [`with_access_point`](Self::with_access_point) also serves a WPA2 access
/// point on a second stack, shared as an [`AccessPointStack`], the radio
/// running both at once.
#[derive(Default)]
pub struct WifiPlugin {
	/// An optional static IPv4 for the station; `None` uses DHCP. The device's
	/// address is a link concern, shared by every socket (server, client, mDNS),
	/// so it lives here on the connection, not on a single `HttpServer`.
	static_ip: Option<[u8; 4]>,
	/// The access point served beside the station, if any.
	#[cfg(feature = "access_point")]
	access_point: Option<access_point::AccessPoint>,
}

impl WifiPlugin {
	/// The board secret naming the network the station joins.
	pub const SSID: &'static str = "WIFI_SSID";
	/// The board secret holding the station's passphrase.
	pub const PASSWORD: &'static str = "WIFI_PASSWORD";

	/// Assign an explicit static IPv4 for the station. A `/24` is assumed with
	/// the gateway at `.1`. Absent any static IP, the station uses DHCP.
	pub fn with_static_ip(mut self, ip: [u8; 4]) -> Self {
		self.static_ip = Some(ip);
		self
	}

	/// Assign a static IPv4 from the `BEET_WIFI_STATIC_IP` env var (dotted, eg
	/// `192.168.0.50`), which `build.rs` exposes from the local `.env`. Absent,
	/// the station falls back to DHCP. A `/24` is assumed with the gateway at
	/// `.1`.
	pub fn with_env_static_ip(mut self) -> Self {
		self.static_ip = option_env!("BEET_WIFI_STATIC_IP").map(parse_ipv4);
		self
	}

	/// Also serve `access_point` beside the station.
	#[cfg(feature = "access_point")]
	pub fn with_access_point(
		mut self,
		access_point: access_point::AccessPoint,
	) -> Self {
		self.access_point = Some(access_point);
		self
	}
}

/// Parse a dotted IPv4 string (eg `192.168.0.50`) into octets. Panics on a
/// malformed address: the value is a compile-time `.env` literal, so a bad one
/// is a build-config error.
fn parse_ipv4(addr: &str) -> [u8; 4] {
	let mut octets = [0u8; 4];
	let mut parts = addr.split('.');
	for octet in octets.iter_mut() {
		*octet = parts
			.next()
			.and_then(|part| part.trim().parse().ok())
			.expect("WIFI_STATIC_IP must be a dotted IPv4 like 192.168.0.50");
	}
	octets
}

impl Plugin for WifiPlugin {
	fn build(&self, app: &mut App) {
		app.insert_resource(WifiConfig {
			static_ip: self.static_ip,
			#[cfg(feature = "access_point")]
			access_point: self.access_point.clone(),
		})
		.add_systems(Startup, start_wifi);

		// The server backend (beet's `HttpServer` component) needs the async
		// action layer to dispatch through `exchange_child`, so it is gated on
		// `action`. Installs the backend + the request-drain system; calling an
		// `HttpServer` entity (ie `CallOnReady::on_spawn()`) then starts its facet.
		//
		// Both the server drain and the client `run_local` path go through
		// beet's async bridge, which needs `AsyncPlugin` (it inserts the
		// `AsyncWorld` resource) and `ActionPlugin`. `RouterPlugin` also adds
		// these, but a plain client/server app has no router, so add them here
		// too. `install_types` installs a plugin only when absent, so it is safe
		// when both are present.
		#[cfg(feature = "action")]
		{
			app.install_types::<ActionPlugin>()
				.install_types::<AsyncPlugin>()
				.add_plugins(http_server::http_server_plugin);
		}

		// The mDNS service browser: beet_net's agnostic browser engine
		// (`MdnsBrowserPlugin` + `handle_udp_packet` observer + `DiscoveredServices`)
		// plus this crate's embassy browser task and the `UdpPacket` queue drain.
		// Spawning an `MdnsBrowser { service_type }` entity then starts browsing
		// once the Stack is up. `mdns` implies `action`, so the engine's commands
		// and the drain's observers are available.
		#[cfg(feature = "mdns")]
		app.add_plugins(mdns_browser::mdns_browser_plugin);
	}
}

/// What [`WifiPlugin`] stashes for [`start_wifi`] to read: an optional static
/// IPv4 (`None` = DHCP) and the access point to serve.
#[derive(Resource, Clone)]
struct WifiConfig {
	static_ip: Option<[u8; 4]>,
	#[cfg(feature = "access_point")]
	access_point: Option<access_point::AccessPoint>,
}

/// smoltcp sockets on the station stack: DHCP, DNS, the client, a server's
/// accept loop, mDNS and a WebSocket each hold one, and a proxy box dials one
/// per tunnel. Allocated on the heap (PSRAM), so the headroom is cheap.
const STATION_SOCKETS: usize = 24;

/// Claim the `WIFI` peripheral, configure the radio from the board's secrets,
/// start the network tasks, and spawn the client driver. Exclusive so it can
/// pull the non-send peripheral and [`Spawner`], and publish the resulting
/// [`Stack`].
///
/// Runs in `Startup`, after `bring_up`'s `PreStartup` (so the chip, embassy,
/// the radio scheduler and the board's secrets are already there).
fn start_wifi(world: &mut World) {
	let config = world.resource::<WifiConfig>().clone();
	let secrets = world.resource::<BoardSecrets>().clone();
	let wifi = world.remove_non_send::<WIFI<'static>>().expect(
		"add Esp32Plugin before WifiPlugin, bring_up provides the WIFI peripheral",
	);
	let spawner = *world.non_send::<Spawner>();

	let station = match station_config(&secrets) {
		Ok(station) => station,
		Err(err) => {
			world.handle_command_error::<WifiPlugin>(err);
			return;
		}
	};
	cfg_if! {
		if #[cfg(feature = "access_point")] {
			let radio_config = match &config.access_point {
				Some(access_point) => match access_point.radio_config(&secrets) {
					Ok(access_point) => {
						RadioConfig::AccessPointStation(station, access_point)
					}
					Err(err) => {
						world.handle_command_error::<WifiPlugin>(err);
						return;
					}
				},
				None => RadioConfig::Station(station),
			};
		} else {
			let radio_config = RadioConfig::Station(station);
		}
	}
	let (controller, interfaces) = esp_radio::wifi::new(
		wifi,
		ControllerConfig::default().with_initial_config(radio_config),
	)
	.expect("failed to initialize Wi-Fi controller");

	// A static IP (a `/24` with the gateway at `.1`) brings the stack up at a
	// known address; otherwise DHCP assigns one. Configured here at station
	// bring-up so every socket (server, client, mDNS) sees the same address
	// from the start.
	let net_config = match config.static_ip {
		Some([a, b, c, d]) => {
			embassy_net::Config::ipv4_static(StaticConfigV4 {
				address: Ipv4Cidr::new(Ipv4Address::new(a, b, c, d), 24),
				gateway: Some(Ipv4Address::new(a, b, c, 1)),
				dns_servers: Default::default(),
			})
		}
		None => embassy_net::Config::dhcpv4(Default::default()),
	};
	let rng = Rng::new();
	let seed = ((rng.random() as u64) << 32) | rng.random() as u64;

	let resources =
		Box::leak(Box::new(StackResources::<STATION_SOCKETS>::new()));
	let (stack, runner) =
		embassy_net::new(interfaces.station, net_config, resources, seed);

	info!("Wi-Fi station joining");
	spawn_driver(spawner, connection_loop(controller));
	spawn_driver(spawner, net_loop(runner));
	spawn_driver(spawner, http_client::client_driver(stack));

	// The access point's own stack, sharing nothing with the station's: no
	// route joins the two.
	#[cfg(feature = "access_point")]
	if let Some(access_point) = &config.access_point {
		let ap_stack = access_point.start(
			spawner,
			interfaces.access_point,
			seed.wrapping_add(1),
		);
		world.insert_non_send(ap_stack);
	}

	// Register the ESP32 transport so beet's `Request::send` routes here. It is
	// a one-time install; a second `WifiPlugin` (or a transport feature compiled
	// into beet_net) would already own it, so just warn rather than panic.
	if Request::set_http_client(http_client::esp_send).is_err() {
		warn!(
			"an HTTP transport was already installed; Request::send will not use Wi-Fi"
		);
	}

	// The WebSocket client transport (mirrors the HTTP client): a driver owning
	// the Stack plus the `Socket::connect` hook. Gated on `sockets`.
	#[cfg(feature = "sockets")]
	{
		spawn_driver(spawner, socket_client::socket_driver(stack));
		if sockets::Socket::set_client(socket_client::esp_connect).is_err() {
			warn!(
				"a WebSocket transport was already installed; Socket::connect will not use Wi-Fi"
			);
		}
	}

	// Stack is Copy and !Send; keep it as a non-send resource so each server
	// accept loop (spawned by the server's backend) can hand a copy to its loop.
	world.insert_non_send(stack);
}

/// The station's radio config, joining the network the board's secrets name.
fn station_config(secrets: &BoardSecrets) -> Result<StationConfig> {
	let ssid = secrets.read_now(WifiPlugin::SSID)?;
	let password = secrets.read_now(WifiPlugin::PASSWORD)?;
	StationConfig::default()
		.with_ssid(ssid.expose())
		.with_password(password.expose().into())
		.xok()
}

/// Keep the station associated, reconnecting on drop-out, the same shape as the
/// stock `wifi-client`/`wifi-server` examples. Logs never name the network or
/// its access point's address, so a board's log identifies neither.
async fn connection_loop(mut controller: WifiController<'static>) {
	loop {
		match controller.connect_async().await {
			Ok(info) => {
				info!(
					"Wi-Fi connected: channel {}, {:?}",
					info.channel, info.authmode
				);
				match controller.wait_for_disconnect_async().await {
					Ok(info) => warn!(
						"Wi-Fi disconnected: {:?}, rssi {}",
						info.reason, info.rssi
					),
					Err(err) => warn!("Wi-Fi disconnected: {err:?}"),
				}
			}
			Err(e) => {
				warn!("connect_async failed: {:?}; retrying in 3s", e);
				Timer::after(Duration::from_secs(3)).await;
			}
		}
	}
}

/// Drive the `embassy-net` stack (polls the device, runs DHCP).
async fn net_loop(mut runner: Runner<'static, Interface<'static>>) {
	runner.run().await
}
