//! The firmware runtime: every capability plugin the build's features turn on,
//! so a binary is this plugin plus its baked entry. What it holds of Beet is a
//! plugin of its own, which a machine without the esp toolchain can link.

use crate::prelude::*;
use beet::prelude::*;

/// Adds the chip's drivers to the [`BeetRuntimePlugin`]: its bring-up and each
/// part the enabled features allow, ie Wi-Fi with the `.env` static IP, the
/// Alvik, the M5StickS3 or the M5CoreS3. What runs is the entry's: pair it
/// with a [`BakedEntry`], as `src/main.rs` does with `firmware.bsx`.
///
/// Its runner never returns, so it needs a board; see
/// [`#[beet_esp::main]`](crate::main).
#[cfg(feature = "device")]
pub struct EspRuntimePlugin;

#[cfg(feature = "device")]
impl Plugin for EspRuntimePlugin {
	fn build(&self, app: &mut App) {
		// the chip first, whose clock the runtime samples as it installs
		app.add_plugins((Esp32Plugin, HealthPlugin))
			.install_types::<BeetRuntimePlugin>();
		// a static IPv4 from `WIFI_STATIC_IP`, so a controller reaches the
		// device at a fixed address with no lookup
		#[cfg(feature = "wifi")]
		app.add_plugins(WifiPlugin::default().with_env_static_ip());
		#[cfg(feature = "alvik")]
		app.add_plugins(AlvikPlugin);
		#[cfg(feature = "m5_stick_s3")]
		app.add_plugins(M5StickS3Plugin);
		#[cfg(feature = "m5_core_s3")]
		app.add_plugins(M5CoreS3Plugin);
	}
}

/// Everything of Beet the firmware installs, by feature, needing no chip: the
/// scene server and router, the page a display shows, the LED's components and
/// the [`extra`](crate::extra) pieces. A plugin of Beet's goes here and never
/// beside a driver, so that the `stand-in` binary, which is this alone, grows
/// as the firmware does (`just size`).
#[derive(Default)]
pub struct BeetRuntimePlugin;

impl Plugin for BeetRuntimePlugin {
	fn build(&self, app: &mut App) {
		app.install_types::<(
			beet::exports::bevy::time::TimePlugin,
			CrateCheckPlugin,
		)>();
		// the scene server and the `$entity` and `$res` bindings a scene binds by
		#[cfg(feature = "scene_server")]
		app.add_plugins(EspScenePlugin)
			.install_types::<RecordPlugin>();
		#[cfg(feature = "led")]
		app.install_types::<LedPlugin>();
		#[cfg(feature = "pixel")]
		app.install_types::<PagePlugin>();
		#[cfg(feature = "action")]
		app.add_plugins(ExtraPlugin);
	}
}

/// Each example scene and the firmware's baked entry load under the
/// firmware's own registrations, the scenes in the build their
/// `<RequireCfg/>` names, so a build with neither a scene server nor an LED has
/// none.
/// On device, through `just test`.
#[cfg(all(
	test,
	feature = "device",
	any(feature = "scene_server", feature = "led")
))]
mod test {
	use crate::prelude::*;
	use beet::prelude::*;

	/// `markup` loaded inert under [`EspRuntimePlugin`], failing on any tag
	/// or spread it does not register.
	fn check(markup: &str) {
		let mut app = App::new();
		app.add_plugins(EspRuntimePlugin);
		BsxParser::spawn_checked(app.world_mut(), markup).unwrap();
		app.world_mut().flush();
	}

	/// A plugin of Beet's installed beside a driver would be in the firmware and
	/// not in its stand-in, which would then weigh too little.
	#[cfg(any(feature = "m5_stick_s3", feature = "m5_core_s3"))]
	#[beet::test]
	fn drivers_register_nothing_of_beets() {
		let types = |app: App| {
			app.world()
				.resource::<AppTypeRegistry>()
				.read()
				.iter()
				.map(|registration| registration.type_info().type_path())
				.filter(|path| {
					path.starts_with("beet_") && !path.starts_with("beet_esp")
				})
				.collect::<HashSet<_>>()
		};
		let mut firmware = App::new();
		firmware.add_plugins(EspRuntimePlugin);
		let mut stand_in = App::new();
		stand_in.add_plugins(BeetRuntimePlugin);
		let stand_in = types(stand_in);
		types(firmware)
			.into_iter()
			.filter(|path| !stand_in.contains(path))
			.collect::<Vec<_>>()
			.xpect_empty();
	}

	/// [`check`] each scene named, relative to `examples/`.
	#[cfg(any(feature = "led", feature = "router"))]
	macro_rules! check_examples {
		($($path:literal),* $(,)?) => {
			$(check(include_str!(concat!("../examples/", $path)));)*
		};
	}

	/// The firmware binary always builds with `scene_server`.
	#[cfg(feature = "scene_server")]
	#[beet::test]
	fn firmware_loads() { check(include_str!("../firmware.bsx")); }

	/// The proxy box's entry, under the box's own proxy registrations.
	#[cfg(all(feature = "proxy", feature = "router"))]
	#[beet::test]
	fn proxy_box_loads() {
		let mut app = App::new();
		app.add_plugins((EspRuntimePlugin, EspProxyPlugin));
		BsxParser::spawn_checked(
			app.world_mut(),
			include_str!("../proxy-box.bsx"),
		)
		.unwrap();
		app.world_mut().flush();
	}

	#[cfg(any(feature = "led", feature = "router"))]
	#[beet::test]
	fn examples_load() {
		#[cfg(feature = "router")]
		check_examples!("app/behavior-tree.bsx");
		#[cfg(feature = "led")]
		check_examples!("led/blinky.bsx");
		#[cfg(feature = "router")]
		check_examples!("net/http-client.bsx", "net/http-server.bsx");
		#[cfg(all(feature = "led", feature = "router"))]
		check_examples!("app/kitchen-sink.bsx");
		#[cfg(all(feature = "flash_store", feature = "router"))]
		check_examples!("app/flash-store.bsx");
		#[cfg(all(feature = "quickjs", feature = "router"))]
		check_examples!(
			"app/ecs-router.bsx",
			"scripting/scripting.bsx",
			"scripting/scripting-watchdog.bsx",
		);
		#[cfg(all(feature = "led", feature = "quickjs", feature = "router"))]
		check_examples!("esp32/led-script.bsx");
		#[cfg(all(feature = "mdns", feature = "router"))]
		check_examples!("net/mdns-browser.bsx", "net/mdns-server.bsx");
		#[cfg(all(feature = "sockets", feature = "router"))]
		check_examples!("net/socket-client.bsx");
	}

	#[cfg(all(feature = "alvik", feature = "router"))]
	#[beet::test]
	fn alvik_examples_load() {
		check_examples!(
			"alvik/arc-test.bsx",
			"alvik/blinky.bsx",
			"alvik/dance-routine.bsx",
			"alvik/drive.bsx",
			"alvik/line-follower.bsx",
			"alvik/rc.bsx",
			"alvik/roomba.bsx",
			"alvik/sensors.bsx",
			"alvik/servo.bsx",
			"alvik/spin-test.bsx",
			"alvik/square-patrol.bsx",
			"alvik/touch-move.bsx",
			"alvik/wheels.bsx",
		);
		#[cfg(feature = "quickjs")]
		check_examples!("alvik/script.bsx");
		#[cfg(feature = "sockets")]
		check_examples!("alvik/perceive-act-body.bsx");
		#[cfg(all(feature = "sockets", feature = "secure"))]
		check_examples!("alvik/perceive-act-body-wss.bsx");
	}
}
