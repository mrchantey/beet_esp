//! The counter on the M5StickS3: a count, two buttons and a shape on its
//! display, the front button adding and the side taking away through the
//! bindings the board ships.
//!
//! [`M5StickS3Plugin`] brings up the power chip, display and buttons
//! [`M5StickS3::spawn`] declares, and [`counter`] is the document, a child of
//! the display in the Material theme.
//!
//! Run with
//! `cargo run --release --no-default-features --features m5_stick_s3 --example counter`.

#![no_std]
#![no_main]

use beet::prelude::material::MaterialStylePlugin;
use beet::prelude::material::classes;
use beet::prelude::*;
use beet_esp::prelude::*;

#[beet_esp::main]
fn main() {
	App::new()
		.add_plugins((
			Esp32Plugin,
			HealthPlugin,
			M5StickS3Plugin,
			MaterialStylePlugin::default(),
			CounterPlugin,
		))
		.add_systems(Startup, setup)
		.run();
}

/// Spawns the board, then the counter on its display.
fn setup(world: &mut World) {
	let display = M5StickS3::spawn(world);
	world
		.entity_mut(display)
		.insert(Classes::new([classes::PAGE]))
		.with_child(counter());
}
