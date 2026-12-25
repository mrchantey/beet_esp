//! Reflectable Alvik route handlers: the one-shot behaviours a scene can wire to
//! an HTTP path. Each is an `#[action(exchange)]` component a scene binds to a path
//! with the generic [`Route`](crate::scene::Route) widget, eg
//! `<Route path="drive" {DriveHandler}/>`. The hardware-agnostic
//! [`SpawnAction`] lives upstream with the generic scene server in [`beet::router`].

use crate::prelude::*;
use beet::prelude::*;

extern crate alloc;
use alloc::format;

/// Forward/back speed for [`DriveHandler`], mm/s.
const DRIVE_SPEED_MM_S: f32 = 60.0;
/// Turn rate (spin in place) for [`DriveHandler`], deg/s.
const TURN_RATE_DEG_S: f32 = 90.0;

/// A continuous drive velocity by name. A scene binds this to a path, eg
/// `<Route path="drive" {DriveHandler}/>`, and the robot keeps moving until
/// `drive/stop` (true RC semantics).
#[action(exchange)]
#[derive(Default, Clone, Component, Reflect)]
#[reflect(Component)]
#[type_path = "alvik"]
pub fn DriveHandler(
	/// `forward`, `back`, `left` or `right`, anything else stopping.
	#[param(path)]
	dir: SmolStr,
	cx: In<ActionContext<RequestParts>>,
	mut drive: Single<&mut DifferentialDrive, With<AlvikRobot>>,
) -> Result<Response> {
	let (linear, angular) = match dir.as_str() {
		"forward" => (DRIVE_SPEED_MM_S, 0.0),
		"back" => (-DRIVE_SPEED_MM_S, 0.0),
		"left" => (0.0, TURN_RATE_DEG_S),
		"right" => (0.0, -TURN_RATE_DEG_S),
		_ => (0.0, 0.0),
	};
	drive.linear = LinearVelocity::from_mm_per_sec(linear);
	drive.angular = AngularVelocity::from_deg_per_sec(angular);
	info!("scene: drive {} ({} mm/s, {} deg/s)", dir, linear, angular);
	Response::ok_text(format!("drive {dir}\n")).xok()
}

/// One UI LED white (on) or black (off). Bound with eg
/// `<Route path="led" {LedHandler}/>`, requested as `led/left/on`.
#[action(exchange)]
#[derive(Default, Clone, Component, Reflect)]
#[reflect(Component)]
#[type_path = "alvik"]
pub fn LedHandler(
	/// The LED, `left` or `right`.
	#[param(path)]
	side: SmolStr,
	/// `on` or `off`.
	#[param(path)]
	state: SmolStr,
	cx: In<ActionContext<RequestParts>>,
	mut leds: Query<(&AlvikLed, &mut LedColor)>,
) -> Result<Response> {
	let want = match side.as_str() {
		"left" => Side::Left,
		_ => Side::Right,
	};
	let color = if state == "on" {
		Color::WHITE
	} else {
		Color::BLACK
	};
	for (_, mut led_color) in
		leds.iter_mut().filter(|(led, _)| led.side == want)
	{
		led_color.0 = color;
	}
	info!("scene: led {} {}", side, state);
	Response::ok_text(format!("led {side} {state}\n")).xok()
}
