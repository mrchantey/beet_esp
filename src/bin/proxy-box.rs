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
//! by a machine, never compiled in, so changing the hosts is a write of the
//! settings, not a rebuild. The box stores only the proxy credential's hash,
//! `PROXY_CREDENTIAL`, the hex of `H(username:realm:password)`. The proxy
//! itself is the baked entry, `proxy-box.bsx`.
//!
//! The settings are written from the operator's entry, which declares the box
//! around the frame it serves and includes `box.bsx`, so the hosts are what
//! the frame reaches (`main.bsx`'s docs).
//!
//! ```sh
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
			RouterPlugin,
			EspProxyPlugin,
			BakedEntry::bsx(include_str!("../../proxy-box.bsx")),
		))
		.run();
}
