//! The proxy box: an access point whose only way out is an authenticated
//! forward proxy.
//!
//! A client joining the box's WPA2 network (`AP_SSID`, `AP_PASSWORD`) gets an
//! address over DHCP and the time over SNTP, both from the box, and no router
//! and no DNS server. Its one way off the network is beet's forward proxy on
//! the box's address, which tunnels an HTTP Digest authenticated CONNECT to a
//! public host its `ALLOWED_HOSTS` names, on port 443, over the box's station, the
//! home network (`WIFI_SSID`, `WIFI_PASSWORD`). Every other host is refused
//! `403`. Every tunnel logs its host, port, outcome and byte counts over RTT,
//! the audit of what the client fetched and what was kept out.
//!
//! Every value above is one of the board's settings, written into its flash
//! by the host, never compiled in, so changing the hosts is a write of the
//! settings, not a rebuild. The box stores only the proxy credential's hash,
//! `PROXY_CREDENTIAL`, the hex of `H(username:realm:password)`.
//!
//! ```sh
//! beet board/secrets/box/execute   # write the box's settings, its hosts config/box.hosts
//! beet box/flash/execute           # build, flash and monitor
//! ```

#![no_std]
#![no_main]

use beet::prelude::*;
use beet_esp::prelude::*;

#[beet_esp::main]
fn main() {
	App::new()
		.add_plugins((
			Esp32Plugin,
			HealthPlugin,
			WifiPlugin::default().with_access_point(AccessPoint::default()),
			ClockPlugin::default().with_access_point_server(),
			EspProxyPlugin,
		))
		.add_systems(Startup, spawn_proxy)
		.run();
}

/// The board secret holding the proxy credential's hash.
const PROXY_CREDENTIAL: &str = "PROXY_CREDENTIAL";

/// Serve the proxy on the access point's address, its credential and hosts
/// the board's.
fn spawn_proxy(mut commands: Commands, secrets: Res<BoardSecrets>) -> Result {
	let hosts = EspProxyPlugin::allowed_hosts(&secrets)?;
	let names: Vec<_> = hosts.hosts().iter().map(HostPattern::as_str).collect();
	info!("proxy allows {}", names.join(","));
	let credential = commands.spawn(secrets.stored(PROXY_CREDENTIAL)).id();
	commands.spawn((
		ProxyServer::new(DEFAULT_PROXY_PORT)
			.with_host(AccessPoint::DEFAULT_ADDRESS.octets())
			.with_decider(hosts),
		ProxyCredentialRef(credential),
		CallOnReady::on_spawn(),
	));
	Ok(())
}
