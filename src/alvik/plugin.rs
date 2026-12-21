//! The [`AlvikPlugin`]: the Alvik driver and per-frame transport systems.

use crate::alvik::driver;
use crate::alvik::events;
use crate::alvik::systems;
use beet::prelude::*;

/// Installs the Alvik driver and transport, and the
/// [`LedPlugin`](crate::utils::led::LedPlugin) whose
/// [`LedColor`](crate::utils::led::LedColor) the `AlvikLed`s reuse. Add after
/// [`Esp32Plugin`](crate::esp32_plugin), which exposes UART1 and the Alvik
/// GPIOs.
///
/// The robot entity tree itself is not spawned here: the firmware's entry
/// (`firmware.bsx`) authors the [`AlvikRobot`] as the scene *root*, the
/// [`Alvik`](super::scenes::Alvik) element, with the scene server as a child,
/// so the robot is the root ancestor a loaded behaviour's agent resolves to.
/// The transport systems below query `With<AlvikRobot>` and so do not care
/// where the robot sits in the tree. To run logic when the robot appears, add
/// an observer on `On<Add<AlvikRobot>>`.
pub struct AlvikPlugin;

impl Plugin for AlvikPlugin {
	fn build(&self, app: &mut App) {
		app.install_types::<crate::utils::led::LedPlugin>()
			.add_systems(Startup, driver::spawn_alvik_driver)
			// Read sensors, then detect touch/move edges off the fresh state.
			.add_systems(
				PreUpdate,
				(systems::apply_status, events::detect_events).chain(),
			)
			// Write any changed command components after app logic.
			.add_systems(
				PostUpdate,
				(
					systems::flush_wheels,
					systems::flush_drive,
					systems::flush_servos,
					systems::flush_alvik_leds,
				),
			);
		// a `<Rotate>` leaf's turn, one command on the wire
		#[cfg(feature = "router")]
		app.add_observer(systems::send_rotate);
	}
}
