//! Scene-driven firmware: the runtime plus its baked entry, `firmware.bsx`. This
//! is the default binary for the crate, `cargo run` flashes it.
//!
//! [`EspRuntimePlugin`] adds every capability the build's features turn on, and
//! [`BakedEntry`] loads `firmware.bsx` on boot: the scene server (`/scene` and
//! `/reset`) with the on-board LED, or under `alvik` the robot with the server
//! as its child. The device's real API arrives over the wire, a pushed scene
//! being parented under the server's router, from which moment its routes are
//! the API.
//!
//! ```sh
//! beet load examples/esp32/led-script.bsx --url=http://192.168.86.222:8337
//! curl http://192.168.86.222:8337/                          # current routes
//! curl http://192.168.86.222:8337/scene/led-script.bsx      # current scene, as pushed
//! curl -X DELETE http://192.168.86.222:8337/scene/led-script.bsx  # despawn scene + reset
//! curl http://192.168.86.222:8337/reset                     # stop hardware
//! ```
//!
//! Run with (bare ESP32, the default): `cargo run --release`
//!
//! Run with (Alvik): `cargo run --release --features alvik`

#![no_std]
#![no_main]

use beet::prelude::*;
use beet_esp::prelude::*;

#[beet_esp::main]
fn main() {
	App::new()
		.add_plugins((
			EspRuntimePlugin,
			BakedEntry::bsx(include_str!("../firmware.bsx")),
		))
		.run();
}
