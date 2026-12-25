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
//! alone, and only to the hosts the board's
//! [`ALLOWED_HOSTS`](BoardAllowedHosts::SETTING) names. Every tunnel ends
//! in one `proxy tunnel` log line over RTT, the board's audit of what was
//! fetched and what was refused.

use super::AccessPointStack;
use super::tcp::EmbassyTcpDialer;
use super::tcp::EmbassyTcpListener;
use super::tcp::TcpBuffers;
use crate::esp32_utils::async_bridge::spawn_driver;
use crate::esp32_utils::flash_secrets::BoardSecrets;
use alloc::sync::Arc;
use beet::prelude::*;
use core::net::Ipv4Addr;
use core::net::SocketAddr;
use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

/// Registers [`ProxyServer`], [`BoardSecret`] and [`BoardAllowedHosts`] and
/// installs the board's backend, so a `(ProxyServer, ProxyCredentialRef,
/// BoardAllowedHosts, CallOnReady)` entity serves on the access point, as
/// `proxy-box.bsx` declares. Add after a [`WifiPlugin`](super::WifiPlugin)
/// serving one.
pub struct EspProxyPlugin;

impl Plugin for EspProxyPlugin {
	fn build(&self, app: &mut App) {
		// installed, not added: `NetPlugin` installs it too beside a router
		app.install_types::<(ActionPlugin, ProxyServerPlugin)>()
			.register_type::<BoardSecret>()
			.register_type::<BoardAllowedHosts>();
		// a second install, ie a test's second app, would already own it
		if ProxyServer::set_backend(start_esp_proxy).is_err() {
			warn!("a proxy backend was already installed");
		}
	}
}

/// The board setting `label` as this entity's [`StoredSecret`], so a scene
/// names a secret the board holds, ie the proxy's credential hash:
///
/// ```bsx
/// <BoardSecret bx:ref="credential" label="PROXY_CREDENTIAL"/>
/// ```
#[derive(Debug, Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
#[component(on_add = hook_ext::entity_hook(BoardSecret::insert_stored))]
pub struct BoardSecret {
	/// The setting's label, written by `beet board/secrets/<role>/execute`.
	pub label: SmolStr,
}

impl BoardSecret {
	/// Insert the setting's [`StoredSecret`] once the [`BoardSecrets`] are
	/// to hand, never in an [`Inert`] tree, ie a load check.
	fn insert_stored(entity: &mut EntityCommands) {
		entity.queue(|mut entity: EntityWorldMut| -> Result {
			if Inert::holds(entity.world(), entity.id()) {
				return Ok(());
			}
			let label = entity
				.get::<BoardSecret>()
				.map(|secret| secret.label.clone())
				.unwrap_or_default();
			let stored = entity
				.world()
				.get_resource::<BoardSecrets>()
				.ok_or_else(|| bevyhow!("`{label}`: the board has no secrets"))?
				.stored(&label);
			entity.insert(stored);
			Ok(())
		});
	}
}

/// Declares the board's [`ALLOWED_HOSTS`](Self::SETTING) as the
/// [`AllowedHosts`] of the [`ProxyServer`] beside it, in whichever order the
/// two land, which decides each tunnel, on port `443` alone, logging the hosts
/// it allows. An absent or malformed setting is an error, which halts a
/// firmware on bevy's default handler, ie the proxy box. One whose handler
/// logs instead is left with an empty [`AllowedHosts`], refusing every host,
/// where a proxy declaring none would admit any.
#[derive(Debug, Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
#[require(AllowedHosts)]
#[component(on_add = hook_ext::entity_hook(BoardAllowedHosts::insert_hosts))]
pub struct BoardAllowedHosts;

impl BoardAllowedHosts {
	/// The board setting naming the hosts, a comma separated list of
	/// [`HostPattern`] ([`AllowedHosts::parse_list`]), ie
	/// `example.org,*.example.com`, written by the operator's entry from
	/// what the box encloses.
	pub const SETTING: &'static str = "ALLOWED_HOSTS";

	/// Insert the board's hosts, never in an [`Inert`] tree, ie a load check.
	fn insert_hosts(entity: &mut EntityCommands) {
		entity.queue(|mut entity: EntityWorldMut| -> Result {
			if Inert::holds(entity.world(), entity.id()) {
				return Ok(());
			}
			let secrets =
				entity.world().get_resource::<BoardSecrets>().ok_or_else(
					|| bevyhow!("the board has no secrets naming its hosts"),
				)?;
			let hosts = AllowedHosts::parse_list(
				secrets.read_now(Self::SETTING)?.expose(),
			)?;
			info!("proxy allows {}", hosts.host_list());
			entity.insert(hosts);
			Ok(())
		});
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

#[cfg(all(test, feature = "router"))]
mod test {
	use super::*;
	use crate::esp32_utils::async_utils::install_async_spawner;

	/// The box's own entry declares the board's hosts on its proxy, whichever
	/// of the two lands first.
	#[beet::test]
	fn the_box_declares_the_boards_hosts() {
		let entry = include_str!("../../proxy-box.bsx");
		// declared, never served: the test board serves no access point
		let unserved = entry.replace(", CallOnReady", "");
		(unserved.len() < entry.len()).xpect_true();
		let mut app = App::new();
		app.add_plugins((
			CrateCheckPlugin,
			RouterPlugin,
			EspProxyPlugin,
			BakedEntry::bsx(unserved),
		))
		.insert_resource(
			BoardSecrets::from_body(
				r#"{"ALLOWED_HOSTS":"example.com,*.example.org"}"#,
			)
			.unwrap(),
		);
		install_async_spawner(&mut app);
		app.world_mut().spawn(crate_registration!());
		app.update();
		app.world_mut()
			.query_filtered_once::<&AllowedHosts, With<ProxyServer>>()
			.iter()
			.map(|hosts| hosts.host_list())
			.collect::<Vec<_>>()
			.xpect_eq(alloc::vec!["example.com,*.example.org".to_string()]);
	}
}
