//! `hello world` on the M5Stack StickS3's panel, each button's edges logged
//! over RTT by name and drawn beneath it.
//!
//! Run with: `cargo run --release --no-default-features --features device --example sticks3_hello`

#![no_std]
#![no_main]

extern crate alloc;

mod sticks3;

use beet::prelude::*;
use beet_esp::prelude::*;
use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::FONT_10X20;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::text::Alignment;
use embedded_graphics::text::Text;
use sticks3::*;

#[beet_esp::main]
fn main() {
	App::new()
		.add_plugins((Esp32Plugin, HealthPlugin, StickS3Plugin))
		.add_systems(PostStartup, hello)
		.run();
}

/// Draws `hello world` centered near the top of the panel.
fn hello(mut hardware: NonSendMut<StickHardware>) -> Result {
	Text::with_alignment(
		"hello world",
		Point::new(WIDTH as i32 / 2, 70),
		MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE),
		Alignment::Center,
	)
	.draw(&mut hardware.panel)
	.map_err(|err| bevyhow!("{err:?}"))?;
	info!("hello world drawn");
	Ok(())
}
