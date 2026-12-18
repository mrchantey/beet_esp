//! A WPA2 access point beside the station, on an `embassy-net` stack of its
//! own.
//!
//! [`WifiPlugin::with_access_point`](super::WifiPlugin::with_access_point)
//! runs the radio as station and access point at once, so a board can serve a
//! network of its own while joining another. The two stacks share nothing:
//! smoltcp never forwards between interfaces, so a client of the access point
//! has no route to the station's network, and the access point hands out no
//! router and no DNS server. What the board serves there is all it reaches.
//!
//! [`AccessPoint::start`] brings the stack up at a static address and serves
//! DHCP on it, edge-dhcp over this module's edge-nal adapter
//! ([`DhcpSocket`]), its leases kept for the life of the task.

use crate::esp32_utils::async_bridge::spawn_driver;
use crate::esp32_utils::flash_secrets::BoardSecrets;
use beet::prelude::*;
use core::net::Ipv4Addr;
use core::net::SocketAddr;
use core::net::SocketAddrV4;
use edge_dhcp::io::server as dhcp_server;
use edge_dhcp::server::Server as DhcpServer;
use edge_dhcp::server::ServerOptions as DhcpOptions;
use embassy_executor::Spawner;
use embassy_net::IpAddress;
use embassy_net::IpEndpoint;
use embassy_net::Ipv4Cidr;
use embassy_net::Runner;
use embassy_net::Stack;
use embassy_net::StackResources;
use embassy_net::StaticConfigV4;
use embassy_net::udp::PacketMetadata;
use embassy_net::udp::UdpSocket;
use embassy_time::Duration;
use embassy_time::Instant;
use embassy_time::Timer;
use esp_radio::wifi::AuthenticationMethod;
use esp_radio::wifi::Interface;
use esp_radio::wifi::ap::AccessPointConfig;

/// The access point's own [`Stack`], published as a non-send resource beside
/// the station's by [`WifiPlugin`](super::WifiPlugin), so a server can listen
/// on one network and dial on the other.
#[derive(Clone, Copy)]
pub struct AccessPointStack(Stack<'static>);

impl AccessPointStack {
	/// The stack.
	pub fn stack(&self) -> Stack<'static> { self.0 }
}

/// A WPA2 access point, its SSID and passphrase the board's `AP_SSID` and
/// `AP_PASSWORD` secrets, serving DHCP from a static address with no router
/// and no DNS server.
#[derive(Debug, Clone, Get, SetWith)]
pub struct AccessPoint {
	/// The board's address on the access point's network, a `/24`.
	address: Ipv4Addr,
	/// The most stations associated at once, and the DHCP leases kept.
	max_stations: u8,
	/// How long a DHCP lease lasts.
	lease: Duration,
}

impl Default for AccessPoint {
	/// [`AccessPoint::DEFAULT_ADDRESS`], four stations, day-long leases.
	fn default() -> Self {
		Self {
			address: Self::DEFAULT_ADDRESS,
			max_stations: 4,
			lease: Duration::from_secs(24 * 60 * 60),
		}
	}
}

impl AccessPoint {
	/// The board secret naming the access point.
	pub const SSID: &'static str = "AP_SSID";
	/// The board secret holding the access point's WPA2 passphrase.
	pub const PASSWORD: &'static str = "AP_PASSWORD";
	/// The board's address unless [`with_address`](Self::with_address) says.
	pub const DEFAULT_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);
	/// The most leases one server keeps, an upper bound on
	/// [`max_stations`](Self::max_stations).
	const MAX_LEASES: usize = 8;
	/// smoltcp sockets on the access point's stack: one listener per proxy
	/// tunnel and a spare, DHCP and SNTP. On the heap (PSRAM).
	const SOCKETS: usize = 24;

	/// The radio half of the access point, its SSID and passphrase read from
	/// the board's secrets.
	///
	/// ## Errors
	///
	/// Errors when either secret is absent, or the passphrase is shorter than
	/// WPA2 allows.
	pub fn radio_config(
		&self,
		secrets: &BoardSecrets,
	) -> Result<AccessPointConfig> {
		let ssid = secrets.read_now(Self::SSID)?;
		let password = secrets.read_now(Self::PASSWORD)?;
		if !(8..=63).contains(&password.expose().len()) {
			bevybail!(
				"`{}` must be 8 to 63 characters for WPA2",
				Self::PASSWORD
			);
		}
		AccessPointConfig::default()
			.with_ssid(ssid.expose())
			.with_auth_method(AuthenticationMethod::Wpa2Personal)
			.with_password(password.expose().into())
			.with_max_connections(
				self.max_stations.min(Self::MAX_LEASES as u8) as u16
			)
			.xok()
	}

	/// Bring the stack up on `interface` at [`address`](Self::address), and
	/// serve DHCP on it.
	pub(super) fn start(
		&self,
		spawner: Spawner,
		interface: Interface<'static>,
		seed: u64,
	) -> AccessPointStack {
		let config = embassy_net::Config::ipv4_static(StaticConfigV4 {
			address: Ipv4Cidr::new(self.address, 24),
			// no router and no DNS: the network reaches the board alone
			gateway: None,
			dns_servers: Default::default(),
		});
		let resources =
			Box::leak(Box::new(StackResources::<{ Self::SOCKETS }>::new()));
		let (stack, runner) =
			embassy_net::new(interface, config, resources, seed);
		info!("access point serving at {}", self.address);
		spawn_driver(spawner, run_stack(runner));
		spawn_driver(spawner, self.clone().serve_dhcp(stack));
		AccessPointStack(stack)
	}

	/// Answer DHCP on `stack` forever, one lease table for the task's life,
	/// so a failed socket never forgets a station's address.
	async fn serve_dhcp(self, stack: Stack<'static>) {
		let mut server = DhcpServer::<_, { Self::MAX_LEASES }>::new(
			|| Instant::now().as_secs(),
			self.address,
		);
		// the first leases after the board's own address
		let [a, b, c, d] = self.address.octets();
		server.range_start = Ipv4Addr::new(a, b, c, d + 1);
		server.range_end = Ipv4Addr::new(a, b, c, d + self.max_stations);
		let mut options = DhcpOptions::new(self.address, None);
		options.lease_duration_secs = self.lease.as_secs() as u32;
		loop {
			let mut rx_meta = [PacketMetadata::EMPTY; 4];
			let mut rx = [0u8; 1024];
			let mut tx_meta = [PacketMetadata::EMPTY; 4];
			let mut tx = [0u8; 1024];
			let mut socket = DhcpSocket(UdpSocket::new(
				stack,
				&mut rx_meta,
				&mut rx,
				&mut tx_meta,
				&mut tx,
			));
			if let Err(err) = socket.0.bind(edge_dhcp::io::DEFAULT_SERVER_PORT)
			{
				warn!("dhcp server bind failed: {err:?}");
				Timer::after(Duration::from_secs(1)).await;
				continue;
			}
			let mut buf = [0u8; 1024];
			if let Err(err) =
				dhcp_server::run(&mut server, &options, &mut socket, &mut buf)
					.await
			{
				warn!("dhcp server stopped: {err:?}, restarting");
				Timer::after(Duration::from_secs(1)).await;
			}
		}
	}
}

/// Drive the access point's stack.
async fn run_stack(mut runner: Runner<'static, Interface<'static>>) {
	runner.run().await
}

/// An `embassy-net` UDP socket as edge-nal's datagram traits, the seam
/// edge-dhcp's server reads and writes through.
struct DhcpSocket<'a>(UdpSocket<'a>);

impl edge_nal::io::ErrorType for DhcpSocket<'_> {
	type Error = edge_nal::io::ErrorKind;
}

impl edge_nal::UdpReceive for DhcpSocket<'_> {
	async fn receive(
		&mut self,
		buffer: &mut [u8],
	) -> Result<(usize, SocketAddr), Self::Error> {
		let (len, meta) = self
			.0
			.recv_from(buffer)
			.await
			.map_err(|_| edge_nal::io::ErrorKind::InvalidData)?;
		let IpAddress::Ipv4(ip) = meta.endpoint.addr;
		Ok((
			len,
			SocketAddr::V4(SocketAddrV4::new(ip, meta.endpoint.port)),
		))
	}
}

impl edge_nal::UdpSend for DhcpSocket<'_> {
	async fn send(
		&mut self,
		remote: SocketAddr,
		data: &[u8],
	) -> Result<(), Self::Error> {
		let SocketAddr::V4(remote) = remote else {
			return Err(edge_nal::io::ErrorKind::Unsupported);
		};
		self.0
			.send_to(
				data,
				IpEndpoint::new(IpAddress::Ipv4(*remote.ip()), remote.port()),
			)
			.await
			.map_err(|_| edge_nal::io::ErrorKind::Other)
	}
}
