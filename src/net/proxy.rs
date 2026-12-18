//! beet's [`ProxyServer`] on the board: listening on its access point,
//! dialing on its station.
//!
//! The proxy core is beet's own [`ForwardProxy`], unchanged: this is only the
//! backend [`ProxyServer::set_backend`] installs, which reads the entity's
//! proxy (its credential a [`StoredSecret`] in the [`BoardSecrets`]), waits for
//! both stacks, and serves on an embassy task until the facet stops. The
//! listener takes the access point's [`AccessPointStack`], the dialer the
//! station's [`Stack`], and nothing else joins them, so a client of the access
//! point reaches the station's network through an authenticated CONNECT
//! alone. Every tunnel ends in one `proxy tunnel` log line over RTT, the
//! board's audit of what was fetched.
//!
//! [`BoardSecrets`]: crate::esp32_utils::flash_secrets::BoardSecrets

use super::AccessPointStack;
use super::tcp::EmbassyTcpDialer;
use super::tcp::EmbassyTcpListener;
use super::tcp::TcpBuffers;
use crate::esp32_utils::async_bridge::spawn_driver;
use alloc::sync::Arc;
use beet::prelude::*;
use core::net::Ipv4Addr;
use core::net::SocketAddr;
use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

/// Registers [`ProxyServer`] and installs the board's backend, so a
/// `(ProxyServer, ProxyCredentialRef, CallOnReady)` entity serves on the
/// access point. Add after a [`WifiPlugin`](super::WifiPlugin) serving one.
pub struct EspProxyPlugin;

impl Plugin for EspProxyPlugin {
	fn build(&self, app: &mut App) {
		app.install_types::<ActionPlugin>()
			.add_plugins(ProxyServerPlugin);
		if ProxyServer::set_backend(start_esp_proxy).is_err() {
			app.world_mut()
				.handle_command_error::<EspProxyPlugin>(bevyhow!(
					"a proxy backend was already installed"
				));
		}
	}
}

/// The bytes buffered by the sockets on each side of a tunnel: a frame on the
/// access point is near, so small windows serve it, while the internet leg's
/// round trip sets a tunnel's throughput, so its receive window is wide.
const ACCESS_POINT_BUFFERS: TcpBuffers = TcpBuffers { rx: 4096, tx: 4096 };
const STATION_BUFFERS: TcpBuffers = TcpBuffers {
	rx: 16384,
	tx: 8192,
};

/// Stops the proxy's embassy task, raised by the backend future's drop.
struct StopOnDrop(Arc<Signal<CriticalSectionRawMutex, ()>>);

impl Drop for StopOnDrop {
	fn drop(&mut self) { self.0.signal(()); }
}

/// beet's proxy backend hook (see [`ProxyServer::set_backend`]): resolve the
/// entity's [`ForwardProxy`], wait for both stacks, then serve on an embassy
/// task until `shutdown` resolves or the facet drops this future.
fn start_esp_proxy(
	entity: AsyncEntity,
	shutdown: OnceValueRx<()>,
) -> LocalBoxedFuture<'static, Result> {
	Box::pin(async move {
		let mut proxy = ProxyServer::forward_proxy(&entity).await?;
		let (host, port) = entity
			.get::<ProxyServer, _>(|server| {
				(
					Ipv4Addr::from(server.host),
					server.port.unwrap_or(DEFAULT_PROXY_PORT),
				)
			})
			.await?;
		let stop: Arc<Signal<CriticalSectionRawMutex, ()>> =
			Arc::new(Signal::new());
		let _stop_on_drop = StopOnDrop(stop.clone());
		// The facet may start before `start_wifi` publishes both stacks, so
		// poll a frame at a time, spawning from inside the world's window, on
		// the embassy thread, where the stacks and spawner may be touched. A
		// window without them hands the proxy back for the next.
		loop {
			let stop = stop.clone();
			let unstarted = entity
				.world()
				.with(move |world: &mut World| {
					let (Some(access_point), Some(station)) = (
						world.get_non_send::<AccessPointStack>().copied(),
						world.get_non_send::<Stack<'static>>().copied(),
					) else {
						return Some(proxy);
					};
					let spawner = *world.non_send::<Spawner>();
					spawn_driver(spawner, async move {
						let listener = EmbassyTcpListener::new(
							spawner,
							access_point.stack(),
							Some(host),
							port,
						)
						.with_buffers(ACCESS_POINT_BUFFERS);
						let dialer = EmbassyTcpDialer::new(spawner, station)
							.with_buffers(STATION_BUFFERS);
						// listening before the station is up, so a dial before
						// the uplink answers `502` rather than nothing at all
						info!("proxy listening on {host}:{port}");
						select(proxy.serve(&listener, &dialer), stop.wait())
							.await;
						info!("proxy on {host}:{port} stopped");
					});
					None
				})
				.await;
			match unstarted {
				Some(returned) => proxy = returned,
				None => break,
			}
		}
		entity
			.insert(Listening(StreamAddr::from(SocketAddr::new(
				host.into(),
				port,
			))))
			.await?;
		shutdown.wait().await;
		Ok(())
	})
}
