//! Behaviour-tree leaves a scene can play over time. Unlike the one-shot
//! [`routes`](super::routes), these are [`Outcome`]-returning actions meant to
//! sit under a [`Sequence`] or [`Repeat`] and tick repeatedly.
//!
//! The fixed-velocity `<SetDrive linear=.. angular=..>` leaf is the upstream,
//! environment-agnostic [`SetDrive`](beet::prelude::SetDrive): it writes the
//! commanded [`DifferentialDrive`] of the entity it acts on, which on the robot
//! is the [`AlvikRobot`] root, resolved by `ActionOfQuery`'s tree root fallback
//! (the robot is the scene root). The leaves below set the robot's own command
//! components, each a robot-wide write, so a scene names them anywhere beneath
//! the robot.

use crate::prelude::*;
use beet::prelude::*;

/// Behaviour-tree leaf: one proportional line-following step. The line's
/// centroid under the three sensors steers the wheels apart by `kp` rpm per
/// sensor of error about `base_rpm`, each wheel clamped to `max_rpm`, and the
/// UI LEDs show green on the line and red while correcting. Loop it with
/// [`Repeat`] for a continuous follower. The defaults are the bench-tuned
/// follower.
#[action]
#[derive(Debug, Clone, Component, Reflect)]
#[reflect(Component, Default)]
#[type_path = "alvik"]
pub fn LineFollowStep(
	/// Both wheels' speed on the line, rpm.
	#[field(default = 30.0_f32)]
	base_rpm: f32,
	/// Steering rpm per sensor of centroid error.
	#[field(default = 20.0_f32)]
	kp: f32,
	/// Either wheel's speed limit, rpm.
	#[field(default = 60.0_f32)]
	max_rpm: f32,
	_cx: In<ActionContext>,
	line: Single<&LineSensors, With<AlvikRobot>>,
	mut wheels: Query<(&Wheel, &mut WheelTarget)>,
	mut leds: Query<&mut LedColor, With<AlvikLed>>,
) -> Outcome {
	let (left, center, right) =
		(line.left as f32, line.center as f32, line.right as f32);
	let weight = left + center + right;
	// the centroid's offset from the center sensor, -1 (right) to 1 (left)
	let error = match weight {
		0.0 => 0.0,
		_ => 2.0 - (left + 2.0 * center + 3.0 * right) / weight,
	};
	let control = (error * kp).clamp(-max_rpm, max_rpm);
	for (wheel, mut target) in &mut wheels {
		let rpm = match wheel.side {
			Side::Left => base_rpm - control,
			Side::Right => base_rpm + control,
		};
		*target = WheelTarget::Speed(AngularVelocity::from_rpm(
			rpm.clamp(-max_rpm, max_rpm),
		));
	}
	let tint = match control.abs() > 0.2 {
		true => Color::srgb(1.0, 0.0, 0.0),
		false => Color::srgb(0.0, 1.0, 0.0),
	};
	for mut led in &mut leds {
		led.0 = tint;
	}
	Outcome::PASS
}

/// Turn away from a wall closer than this (mm).
const ROOMBA_NEAR_MM: f32 = 200.0;

/// Behaviour-tree leaf: one roomba step. Drive forward until the centre ToF
/// reads a wall closer than [`ROOMBA_NEAR_MM`], then spin right to clear it.
/// Loop it with [`Repeat`].
#[action]
#[derive(Default, Clone, Component, Reflect)]
#[reflect(Component)]
#[type_path = "alvik"]
pub fn RoombaStep(
	_cx: In<ActionContext>,
	tof: Single<&Tof, With<AlvikRobot>>,
	mut drive: Single<&mut DifferentialDrive, With<AlvikRobot>>,
) -> Outcome {
	if tof.center.as_millimeters() <= ROOMBA_NEAR_MM {
		drive.linear = LinearVelocity::from_mm_per_sec(0.0);
		drive.angular = AngularVelocity::from_deg_per_sec(-90.0);
	} else {
		drive.linear = LinearVelocity::from_mm_per_sec(50.0);
		drive.angular = AngularVelocity::from_deg_per_sec(0.0);
	}
	Outcome::PASS
}

/// Asks the robot to turn in place by an angle, carried to the wire by the
/// driver: the [`Rotate`] leaf's request.
#[derive(Debug, Clone, Copy, Event)]
pub struct RotateRequested(pub Angle);

/// Behaviour-tree leaf: turn in place by `degrees`, positive left, which the
/// robot's own controller runs to completion, then pass.
#[action]
#[derive(Debug, Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
#[type_path = "alvik"]
pub fn Rotate(
	/// The turn, degrees, positive left.
	#[field]
	degrees: f32,
	_cx: In<ActionContext>,
	mut commands: Commands,
) -> Outcome {
	commands.trigger(RotateRequested(Angle::from_degrees(degrees)));
	Outcome::PASS
}

/// Behaviour-tree leaf: move a servo to `degrees`, 0 to 180, then pass.
#[action]
#[derive(Debug, Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
#[type_path = "alvik"]
pub fn SetServo(
	/// The servo moved.
	#[field]
	servo: ServoId,
	/// Its position, degrees.
	#[field]
	degrees: f32,
	_cx: In<ActionContext>,
	mut servos: Query<&mut Servo>,
) -> Outcome {
	for mut target in servos.iter_mut().filter(|target| target.id == servo) {
		target.position = Angle::from_degrees(degrees);
	}
	Outcome::PASS
}

/// Behaviour-tree leaf: run a wheel, or both, at `rpm`, then pass. The speed
/// holds until the next command.
#[action]
#[derive(Debug, Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
#[type_path = "alvik"]
pub fn SetWheels(
	/// The wheel run, both when absent.
	#[field]
	side: Option<Side>,
	/// Its speed, rpm, negative reverse.
	#[field]
	rpm: f32,
	_cx: In<ActionContext>,
	mut wheels: Query<(&Wheel, &mut WheelTarget)>,
) -> Outcome {
	for (_, mut target) in wheels
		.iter_mut()
		.filter(|(wheel, _)| side.is_none_or(|side| side == wheel.side))
	{
		*target = WheelTarget::Speed(AngularVelocity::from_rpm(rpm));
	}
	Outcome::PASS
}

/// Behaviour-tree leaf: show a color on a UI LED, or both, then pass. With a
/// `fade` the LED cycles the hue wheel from there instead, until the next
/// `<SetLed>` or a reset.
#[action]
#[derive(Debug, Clone, Component, Reflect)]
#[reflect(Component, Default)]
#[type_path = "alvik"]
pub fn SetLed(
	/// The LED set, both when absent.
	#[field]
	side: Option<Side>,
	/// The color shown, off by default.
	#[field(default = Color::BLACK)]
	color: Color,
	/// A fade replacing the color, ie `fade=HueFade{step:3.0}`.
	#[field]
	fade: Option<HueFade>,
	_cx: In<ActionContext>,
	mut leds: Query<(Entity, &AlvikLed, &mut LedColor)>,
	mut commands: Commands,
) -> Outcome {
	for (entity, _, mut led) in leds
		.iter_mut()
		.filter(|(_, led, _)| side.is_none_or(|side| side == led.side))
	{
		led.0 = color;
		match fade {
			Some(fade) => commands.entity(entity).insert(fade),
			None => commands.entity(entity).remove::<HueFade>(),
		};
	}
	Outcome::PASS
}
