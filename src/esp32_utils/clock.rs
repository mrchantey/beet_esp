//! Wall-clock time over SNTP, wired into beet's [`time_ext`] clock hook.
//!
//! A bare ESP32 has a monotonic clock (embassy `Instant`) but no wall clock —
//! nothing knows the date until something tells it. beet exposes a hook for
//! exactly this: [`time_ext::set_now`] installs the function backing
//! [`time_ext::now`] / [`time_ext::try_now`]. This module is the ESP32 adapter
//! that fills it in.
//!
//! [`ClockPlugin`] spawns a task that, once Wi-Fi is up, asks an NTP server for
//! the time (a single 48-byte UDP exchange — RFC 4330 SNTP), anchors it against
//! the monotonic clock, and installs the `now` source. Until that first sync
//! lands, [`time_ext::try_now`] returns an error (and [`time_ext::now`] panics),
//! so callers can tell "still loading" from a real time. The task re-syncs
//! hourly to bound drift.
//!
//! [`ClockPlugin::with_access_point_server`] also answers SNTP on the board's
//! access point ([`AccessPointStack`]), so a client there with no other route
//! keeps time from the board's, only once the board itself has synced.
//!
//! Requires [`WifiPlugin`](crate::net::WifiPlugin) (it shares the network
//! [`Stack`]); add `ClockPlugin` after it.

use crate::esp32_utils::async_bridge::spawn_driver;
#[cfg(feature = "access_point")]
use crate::net::AccessPointStack;
use beet::prelude::*;
use core::cell::Cell;
use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering;
use core::time::Duration;
use critical_section::Mutex;
use embassy_executor::Spawner;
use embassy_net::IpAddress;
use embassy_net::IpEndpoint;
use embassy_net::Stack;
use embassy_net::dns::DnsQueryType;
use embassy_net::udp::PacketMetadata;
use embassy_net::udp::UdpSocket;
use embassy_time::Duration as EmbassyDuration;
use embassy_time::Instant;
use embassy_time::Timer;
use embassy_time::with_timeout;

/// Default NTP server, resolved via the DHCP-provided DNS.
const DEFAULT_NTP_SERVER: &str = "pool.ntp.org";
/// Seconds between the NTP epoch (1900-01-01) and the Unix epoch (1970-01-01).
const NTP_UNIX_OFFSET_SECS: u64 = 2_208_988_800;
/// How long to wait for an NTP reply before giving up on a sync attempt.
const SNTP_TIMEOUT: EmbassyDuration = EmbassyDuration::from_secs(5);
/// How long to wait before retrying after a failed sync.
const RETRY_DELAY: EmbassyDuration = EmbassyDuration::from_secs(10);
/// Interval between successful syncs — re-poll to bound oscillator drift.
const RESYNC_INTERVAL: EmbassyDuration = EmbassyDuration::from_secs(3600);

/// Unix time, in milliseconds, that corresponds to monotonic `Instant` zero
/// (device boot). `now = BOOT_UNIX_MILLIS + Instant::now().as_millis()`. Updated
/// on every sync, so re-syncs re-discipline the clock without reinstalling.
///
/// A `critical_section` cell rather than an atomic: Xtensa has no native 64-bit
/// atomics, and the access is rare (once per sync / per `now` call).
static BOOT_UNIX_MILLIS: Mutex<Cell<i64>> = Mutex::new(Cell::new(0));
/// Set once the first sync has populated [`BOOT_UNIX_MILLIS`] and the `now`
/// source has been installed.
static SYNCED: AtomicBool = AtomicBool::new(false);
/// The last sync, what the board's own SNTP answers name as its reference.
static LAST_SYNC: Mutex<Cell<Option<Upstream>>> = Mutex::new(Cell::new(None));

/// What the board's clock last synced from, served as its SNTP reference.
/// The server's half is kept only where the board serves SNTP.
#[derive(Clone, Copy)]
struct Upstream {
	/// Unix time, in milliseconds, of the sync.
	unix_millis: u64,
	/// The upstream server's stratum.
	#[cfg(any(feature = "access_point", test))]
	stratum: u8,
	/// The upstream server's IPv4 address, an SNTP reference id.
	#[cfg(any(feature = "access_point", test))]
	addr: [u8; 4],
}

/// Update the boot anchor (the Unix-millis value at monotonic time zero).
fn store_anchor(boot_unix_millis: i64) {
	critical_section::with(|cs| {
		BOOT_UNIX_MILLIS.borrow(cs).set(boot_unix_millis)
	});
}

/// The [`NowFn`] installed via [`time_ext::set_now`]: the boot anchor plus
/// monotonic uptime.
fn sntp_now() -> Duration {
	let boot = critical_section::with(|cs| BOOT_UNIX_MILLIS.borrow(cs).get());
	let uptime = Instant::now().as_millis() as i64;
	Duration::from_millis((boot + uptime).max(0) as u64)
}

/// Plugin that keeps wall-clock time synced over SNTP and serves it through
/// beet's [`time_ext`] clock hook. Add after
/// [`WifiPlugin`](crate::net::WifiPlugin).
#[derive(Clone, Resource)]
pub struct ClockPlugin {
	server: &'static str,
	/// whether to answer SNTP on the board's access point
	#[cfg(feature = "access_point")]
	serve_access_point: bool,
}

impl ClockPlugin {
	/// Sync against the given NTP server (host name or IP literal).
	pub fn new(server: &'static str) -> Self {
		Self {
			server,
			#[cfg(feature = "access_point")]
			serve_access_point: false,
		}
	}

	/// Also answer SNTP on the board's [`AccessPointStack`], once synced.
	#[cfg(feature = "access_point")]
	pub fn with_access_point_server(mut self) -> Self {
		self.serve_access_point = true;
		self
	}
}

impl Default for ClockPlugin {
	fn default() -> Self { Self::new(DEFAULT_NTP_SERVER) }
}

impl Plugin for ClockPlugin {
	fn build(&self, app: &mut App) {
		app.insert_resource(self.clone());
		app.add_systems(PostStartup, spawn_clock);
	}
}

/// Spawn the SNTP loop, and the access point's server where asked. Exclusive
/// so it can read the non-send [`Stack`] and [`Spawner`]; runs in
/// `PostStartup`, after Wi-Fi's `start_wifi`.
fn spawn_clock(world: &mut World) {
	let stack = *world.non_send::<Stack<'static>>();
	let spawner = *world.non_send::<Spawner>();
	let plugin = world.resource::<ClockPlugin>().clone();
	spawn_driver(spawner, clock_loop(stack, plugin.server));
	#[cfg(feature = "access_point")]
	if plugin.serve_access_point {
		match world.get_non_send::<AccessPointStack>() {
			Some(access_point) => {
				spawn_driver(spawner, serve_sntp(access_point.stack()));
			}
			None => world.handle_command_error::<ClockPlugin>(bevyhow!(
				"`ClockPlugin::with_access_point_server` needs \
				 `WifiPlugin::with_access_point`"
			)),
		}
	}
}

/// Wait for the network, then sync forever: install the `now` source on the
/// first success and re-poll on the interval, backing off on failure.
async fn clock_loop(stack: Stack<'static>, server: &'static str) {
	stack.wait_config_up().await;
	loop {
		match sync_once(stack, server).await {
			Ok(upstream) => {
				let unix_millis = upstream.unix_millis;
				critical_section::with(|cs| {
					LAST_SYNC.borrow(cs).set(Some(upstream))
				});
				let uptime = Instant::now().as_millis() as i64;
				store_anchor(unix_millis as i64 - uptime);
				// First sync: hand the source to beet so `time_ext::now` works.
				if !SYNCED.swap(true, Ordering::Relaxed) {
					if time_ext::set_now(sntp_now).is_err() {
						warn!("a `now` clock source was already installed");
					}
					info!(
						"SNTP synced; wall clock now available (unix_millis={})",
						unix_millis
					);
				} else {
					info!("SNTP re-synced (unix_millis={})", unix_millis);
				}
				Timer::after(RESYNC_INTERVAL).await;
			}
			Err(e) => {
				warn!("SNTP sync failed: {}; retrying in 10s", e);
				Timer::after(RETRY_DELAY).await;
			}
		}
	}
}

/// One SNTP exchange: resolve the server, send a request, parse the transmit
/// timestamp, and return the upstream's time and identity.
async fn sync_once(
	stack: Stack<'static>,
	server: &str,
) -> Result<Upstream, &'static str> {
	// `dns_query` short-circuits IP literals, so this covers both forms.
	let addrs = stack
		.dns_query(server, DnsQueryType::A)
		.await
		.map_err(|_| "DNS lookup for NTP server failed")?;
	let addr: IpAddress =
		*addrs.first().ok_or("no DNS results for NTP server")?;
	let remote = IpEndpoint::new(addr, 123);

	let mut rx_meta = [PacketMetadata::EMPTY; 4];
	let mut rx_buf = [0u8; 128];
	let mut tx_meta = [PacketMetadata::EMPTY; 4];
	let mut tx_buf = [0u8; 128];
	let mut socket = UdpSocket::new(
		stack,
		&mut rx_meta,
		&mut rx_buf,
		&mut tx_meta,
		&mut tx_buf,
	);
	// Ephemeral local port; the stack picks one.
	socket.bind(0).map_err(|_| "UDP bind failed")?;

	// SNTP request: first byte packs LI=0, VN=4, Mode=3 (client). Rest zeroed.
	let mut request = [0u8; 48];
	request[0] = 0x23;
	socket
		.send_to(&request, remote)
		.await
		.map_err(|_| "UDP send failed")?;

	let mut response = [0u8; 48];
	let received =
		with_timeout(SNTP_TIMEOUT, socket.recv_from(&mut response)).await;
	let (len, _) = match received {
		Ok(Ok(pair)) => pair,
		Ok(Err(_)) => return Err("UDP receive error"),
		Err(_) => return Err("SNTP timed out"),
	};
	if len < 48 {
		return Err("short SNTP response");
	}
	// LI 3 is an unsynchronized server, and stratum 0 a kiss-o'-death
	if response[0] >> 6 == 3 || response[1] == 0 {
		return Err("the NTP server is not synchronized");
	}

	// Transmit timestamp: 32-bit seconds at bytes 40..44, fraction at 44..48,
	// both big-endian, counted from the NTP epoch.
	let secs = u32::from_be_bytes([
		response[40],
		response[41],
		response[42],
		response[43],
	]) as u64;
	let frac = u32::from_be_bytes([
		response[44],
		response[45],
		response[46],
		response[47],
	]) as u64;
	if secs == 0 {
		return Err("invalid (zero) SNTP timestamp");
	}
	let unix_secs = secs
		.checked_sub(NTP_UNIX_OFFSET_SECS)
		.ok_or("SNTP timestamp before the Unix epoch")?;
	// fraction is a 2^32 fixed-point fraction of a second.
	let millis = unix_secs * 1000 + (frac * 1000 >> 32);
	Ok(Upstream {
		unix_millis: millis,
		#[cfg(any(feature = "access_point", test))]
		stratum: response[1],
		#[cfg(any(feature = "access_point", test))]
		addr: {
			let IpAddress::Ipv4(addr) = addr;
			addr.octets()
		},
	})
}

/// Answer SNTP on `stack` forever, from the board's own clock, staying
/// silent until it has synced so a client never takes the board's boot time.
#[cfg(feature = "access_point")]
async fn serve_sntp(stack: Stack<'static>) {
	let mut rx_meta = [PacketMetadata::EMPTY; 4];
	let mut rx_buf = [0u8; 256];
	let mut tx_meta = [PacketMetadata::EMPTY; 4];
	let mut tx_buf = [0u8; 256];
	let mut socket = UdpSocket::new(
		stack,
		&mut rx_meta,
		&mut rx_buf,
		&mut tx_meta,
		&mut tx_buf,
	);
	if let Err(err) = socket.bind(123) {
		warn!("SNTP server bind failed: {err:?}");
		return;
	}
	info!("SNTP server answering on the access point");
	let mut request = [0u8; 48];
	loop {
		let Ok((len, meta)) = socket.recv_from(&mut request).await else {
			continue;
		};
		let received = sntp_now();
		let upstream = critical_section::with(|cs| LAST_SYNC.borrow(cs).get());
		let Some(upstream) =
			upstream.filter(|_| SYNCED.load(Ordering::Relaxed))
		else {
			debug!("SNTP request before the first sync, not answered");
			continue;
		};
		let Some(reply) = sntp_reply(&request[..len], upstream, received)
		else {
			continue;
		};
		if let Err(err) = socket.send_to(&reply, meta.endpoint).await {
			warn!("SNTP reply failed: {err:?}");
		}
	}
}

/// The server reply to an SNTP client `request` received at `received`, from
/// a clock last synced from `upstream`, `None` for a packet that is not a
/// client request.
#[cfg(any(feature = "access_point", test))]
fn sntp_reply(
	request: &[u8],
	upstream: Upstream,
	received: Duration,
) -> Option<[u8; 48]> {
	// mode 3 is a client
	if request.len() < 48 || request[0] & 0x07 != 3 {
		return None;
	}
	let mut reply = [0u8; 48];
	// LI 0, the client's version, mode 4 (server)
	reply[0] = (request[0] & 0x38) | 4;
	reply[1] = upstream.stratum.saturating_add(1).min(15);
	// the client's poll interval, and a millisecond's precision (2^-10 s)
	reply[2] = request[2];
	reply[3] = (-10i8) as u8;
	// root dispersion: an eighth of a second, a timer's drift between syncs
	reply[8..12].copy_from_slice(&0x0000_2000u32.to_be_bytes());
	reply[12..16].copy_from_slice(&upstream.addr);
	reply[16..24].copy_from_slice(&ntp_timestamp(Duration::from_millis(
		upstream.unix_millis,
	)));
	// the client's transmit timestamp, which it checks as our originate
	reply[24..32].copy_from_slice(&request[40..48]);
	reply[32..40].copy_from_slice(&ntp_timestamp(received));
	reply[40..48].copy_from_slice(&ntp_timestamp(sntp_now()));
	Some(reply)
}

/// `unix` as a 64-bit NTP timestamp: seconds since 1900, then a 2^32
/// fraction of a second.
#[cfg(any(feature = "access_point", test))]
fn ntp_timestamp(unix: Duration) -> [u8; 8] {
	let secs = (unix.as_secs() + NTP_UNIX_OFFSET_SECS) as u32;
	let frac = ((unix.subsec_nanos() as u64) << 32) / 1_000_000_000;
	let mut stamp = [0u8; 8];
	stamp[..4].copy_from_slice(&secs.to_be_bytes());
	stamp[4..].copy_from_slice(&(frac as u32).to_be_bytes());
	stamp
}

/// The SNTP wire format. The sync itself is proven end to end on a board by
/// `net::box_client`'s `keeps_time_from_the_box`.
#[cfg(test)]
mod test {
	use super::*;

	fn upstream() -> Upstream {
		Upstream {
			unix_millis: 1_800_000_000_000,
			stratum: 2,
			addr: [1, 2, 3, 4],
		}
	}

	#[beet::test]
	fn answers_a_client() {
		let mut request = [0u8; 48];
		request[0] = 0x23;
		request[40..48].copy_from_slice(&[9; 8]);
		let reply =
			sntp_reply(&request, upstream(), Duration::from_secs(5)).unwrap();
		// LI 0, version 4, mode 4
		reply[0].xpect_eq(0x24);
		reply[1].xpect_eq(3);
		reply[12..16].to_vec().xpect_eq(alloc::vec![1, 2, 3, 4]);
		reply[24..32].to_vec().xpect_eq(alloc::vec![9; 8]);
	}

	#[beet::test]
	fn ignores_a_server() {
		let mut request = [0u8; 48];
		request[0] = 0x24;
		sntp_reply(&request, upstream(), Duration::ZERO).xpect_none();
	}

	#[beet::test]
	fn stamps_ntp_time() {
		// the Unix epoch is 2208988800 seconds after NTP's, half a second on
		ntp_timestamp(Duration::from_millis(500))
			.xpect_eq([0x83, 0xAA, 0x7E, 0x80, 0x80, 0, 0, 0]);
	}
}
