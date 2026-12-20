//! Wi-Fi WebSocket client as a Bevy app, using beet's socket types.
//!
//! [`WifiPlugin`] joins the network the board's `WIFI_SSID`/`WIFI_PASSWORD`
//! secrets name and installs the esp `Socket::connect` transport. On `Startup` a
//! [`Socket`] connects to `BEET_SOCKET_SERVER` (from the local `.env`); on
//! [`SocketReady`] it sends a text message and logs every message the server
//! echoes back, then closes cleanly when the echo returns.
//!
//! Start the host echo server first (`beet socket-server`), then:
//! `cargo run --release --no-default-features --features wifi,action,sockets --example socket_client`
//!
//! A `wss://` server, ie `beet socket-server` with its dev cert, adds the
//! `secure` feature, pinning the server to that cert's key.

#![no_std]
#![no_main]

use beet::prelude::sockets::*;
use beet::prelude::*;
// disambiguate the socket `Message` enum from bevy's `Message` trait.
use beet::prelude::sockets::Message;
use beet_esp::prelude::*;

/// The `host:port` the device connects to, from the local `.env` (`build.rs`
/// forwards it as a `cargo:rustc-env`). Optional like every socket target, so
/// the example builds without it and says what is missing when run.
const SOCKET_SERVER: Option<&str> = option_env!("BEET_SOCKET_SERVER");

#[beet_esp::main]
fn main() {
	App::new()
		.add_plugins((Esp32Plugin, HealthPlugin, WifiPlugin::default()))
		.add_systems(Startup, connect_socket)
		.run();
}

/// Spawn the socket entity, connecting to [`SOCKET_SERVER`], with its
/// ready/recv observers.
fn connect_socket(mut commands: Commands) {
	let Some(server) = SOCKET_SERVER else {
		error!("set BEET_SOCKET_SERVER in .env to the echo server's host:port");
		return;
	};
	info!("connecting websocket to `{}`", server);
	commands.spawn((
		Socket::insert_on_connect_with_trust(server, trust()),
		OnSpawn::observe(on_ready),
		OnSpawn::observe(on_recv),
	));
}

/// A `wss://` server is pinned to beet's dev cert key, which a `secure`
/// build embeds; a `ws://` one carries no certificate.
fn trust() -> PeerTrust {
	#[cfg(feature = "secure")]
	return PeerTrust::PinnedKey(beet_esp::net::tls_client::dev_cert_key());
	#[cfg(not(feature = "secure"))]
	return PeerTrust::PublicRoots;
}

/// On connect, greet the server.
fn on_ready(ev: On<SocketReady>, mut commands: Commands) {
	info!("socket ready; sending greeting");
	commands
		.entity(ev.target())
		.trigger_target(MessageSend(Message::text("gday from esp32")));
}

/// Log each echoed message; close once our greeting returns.
fn on_recv(ev: On<MessageRecv>, mut commands: Commands) {
	match ev.event().inner() {
		Message::Text(text) => {
			info!("echo received: {}", text);
			commands
				.entity(ev.target())
				.trigger_target(MessageSend(Message::Close(None)));
		}
		Message::Close(_) => info!("socket closed cleanly"),
		other => info!("recv: {:?}", other),
	}
}
