//! Alvik scene support: the [`AlvikScenePlugin`] registration of the Alvik
//! route/action/scene types a loaded scene can carry, the [`Alvik`] root element
//! that assembles the robot bundle, the Alvik [`ResetScene`] handler, and the
//! [`AlvikScript`] authoring widget. The hardware-agnostic scene server and its
//! meta-routes ([`SceneServer`], [`SceneStore`]) live upstream in
//! [`beet::router`].

use crate::prelude::*;
// Only the `<AlvikScript>` template (gated on a scripting backend) names `String`.
#[cfg(feature = "quickjs")]
use alloc::string::String;
use beet::prelude::*;

/// Registers every Alvik route/action/scene type a loaded scene can carry, the
/// route-path and script authoring templates, and the Alvik [`ResetScene`]
/// handler (stop motors + wheels). The generic types (`SpawnAction`,
/// `EndInDuration`, `Script`) are registered by
/// [`EspScenePlugin`](crate::scene::EspScenePlugin), which adds this plugin under
/// the `alvik` feature.
pub struct AlvikScenePlugin;

impl Plugin for AlvikScenePlugin {
	fn build(&self, app: &mut App) {
		app.register_type::<DriveHandler>()
			.register_type::<LedHandler>()
			// the leaves
			.register_type::<LineFollowStep>()
			.register_type::<RoombaStep>()
			.register_type::<Rotate>()
			.register_type::<SetServo>()
			.register_type::<SetWheels>()
			.register_type::<SetLed>()
			// the robot's hardware, authored under `<Alvik>`, and its state, which
			// a scene reads, ie `$entity:AlvikRobot/LineSensors`
			.register_type::<AlvikRobot>()
			.register_type::<AlvikLed>()
			.register_type::<Wheel>()
			.register_type::<LeftWheel>()
			.register_type::<RightWheel>()
			.register_type::<WheelTarget>()
			.register_type::<WheelState>()
			.register_type::<Servo>()
			.register_type::<Connected>()
			.register_type::<FirmwareVersion>()
			.register_type::<BehaviorCode>()
			.register_type::<BatterState>()
			.register_type::<Illuminator>()
			.register_type::<BuiltinLed>()
			.register_type::<LineSensors>()
			.register_type::<ColorSensor>()
			.register_type::<Tof>()
			.register_type::<Imu>()
			.register_type::<Orientation>()
			.register_type::<RobotPose>()
			.register_type::<TouchValue>()
			.register_type::<MotionValue>()
			// each event a scene reacts to, `<Sequence {RunOn<Shaken>}>`
			.install_types::<(
				RunOn<TouchPressed>,
				RunOn<Shaken>,
				RunOn<Lifted>,
				RunOn<Dropped>,
				RunOn<Tilted>,
			)>()
			// The `<Alvik>` root element: assembles the robot's hardware bundle and
			// slots its body (the scene server). The firmware boots the server under
			// the robot, so the robot is the scene root and a loaded `<SetDrive>` leaf
			// resolves its `DifferentialDrive` to the robot via root-ancestor (no
			// marker needed).
			.install_types::<Alvik>()
			.add_observer(reset_robot);
		// The script step, carrying its own source, beside the `ScriptState` it
		// threads (registered once in `EspScenePlugin`), and the `<AlvikScript>`
		// authoring template over it.
		#[cfg(feature = "quickjs")]
		app.register_type::<super::scripting::AlvikScriptStep>()
			.install_types::<AlvikScript>();
	}
}

/// Alvik [`ResetScene`] handler: stop the motors and wheels — the safe resting
/// state. The UI LEDs are turned off by the generic
/// [`reset_leds`](crate::scene::reset_leds).
///
/// A plain [`Query`], not a [`Single`]: a reset handler must never fail
/// validation (an empty robot query would skip or, worse, route an error that
/// re-triggers the reset), so it iterates zero-or-one robot instead. Reset is
/// also the error-recovery path (see `scene::trigger_reset_on_error`), so it has
/// to be infallible.
fn reset_robot(
	_ev: On<ResetScene>,
	mut drives: Query<&mut DifferentialDrive, With<AlvikRobot>>,
	mut wheels: Query<&mut WheelTarget>,
) {
	info!("reset: stopping motors and wheels");
	for mut drive in &mut drives {
		drive.linear = LinearVelocity::default();
		drive.angular = AngularVelocity::default();
	}
	for mut target in &mut wheels {
		*target = WheelTarget::Speed(AngularVelocity::from_rpm(0.0));
	}
}

/// The `<Alvik>` root element: the robot's fixed hardware bundle (the
/// [`AlvikRobot`] marker, every state + sensor component including the
/// commanded [`DifferentialDrive`], and the wheel and servo children), with a
/// `<slot/>` hosting what the entry authors: its RGB UI LEDs and the scene
/// server, so the boot tree is
/// `<Alvik><AlvikLed side="Left"/><AlvikLed side="Right"/><HttpServer {CallOnReady}>..</HttpServer></Alvik>`.
///
/// Because the robot is the *root* of that tree, a loaded behaviour's
/// [`ActionOfQuery`] resolves the entity it acts on to this one by its tree root
/// fallback (a pushed scene mounts under the server's router, whose root
/// ancestor is the robot). So a `<SetDrive>` leaf writes the robot's `DifferentialDrive` with no
/// marker, no `ActionOf` and no resource; a route whose agent lacks a
/// `DifferentialDrive` errors loudly, the desired feedback.
///
/// Mirrors beet's [`Foxie`](beet::prelude::Foxie) template: a Rust `#[template]`
/// has no neutral host (a bare `<Entity>` is `.bsx`-only), so an inert `<span>` carries
/// the bundle and the slot, and one each the wheels and servos. The `Element` is
/// harmless on a hardware entity (it is never rendered), and the robot's
/// transport systems query `With<AlvikRobot>` regardless.
#[template]
pub fn Alvik() -> impl Bundle {
	rsx! {
		<span {(
			AlvikRobot,
			// Grouped into sub-bundles: a flat tuple would exceed the 15-element
			// `Bundle` impl. State, then sensors.
			(
				Connected::default(),
				FirmwareVersion::default(),
				BehaviorCode::default(),
				BatterState::default(),
				Illuminator(true),
				BuiltinLed(false),
			),
			(
				LineSensors::default(),
				ColorSensor::default(),
				Tof::default(),
				Imu::default(),
				Orientation::default(),
				RobotPose::default(),
				// Commanded velocity: the upstream `SetDrive` leaf writes this on the
				// robot (its agent, resolved as the root ancestor), and `flush_drive`
				// sends it to the wire.
				DifferentialDrive::default(),
				TouchValue::default(),
				MotionValue::default(),
			),
		)}>
			// the wheels and servos are children beside the slot's, never a
			// `children![]` in the bundle, whose `Children` the slot's would
			// duplicate
			<span {(
				LeftWheel,
				WheelState::default(),
				WheelTarget::Speed(AngularVelocity::default()),
			)}/>
			<span {(
				RightWheel,
				WheelState::default(),
				WheelTarget::Speed(AngularVelocity::default()),
			)}/>
			<span {Servo {
				id: ServoId::A,
				position: Angle::from_degrees(90.0),
			}}/>
			<span {Servo {
				id: ServoId::B,
				position: Angle::from_degrees(90.0),
			}}/>
			<slot/>
		</span>
	}
}

// ---------------------------------------------------------------------------
// Alvik authoring widgets
// ---------------------------------------------------------------------------

// `<SetDrive linear=60 angular=0/>` resolves to the upstream, environment-agnostic
// `beet::prelude::SetDrive` leaf (registered by `ActionPlugin`): it writes the
// commanded `DifferentialDrive` of the entity it acts on, which on the robot is
// `firmware.bsx`'s `<Alvik>` root, resolved by `ActionOfQuery`'s tree root
// fallback since a pushed scene mounts beneath it. No firmware façade, no marker.

/// `<AlvikScript script="...">` — a behaviour-tree leaf running a
/// script robot controller each tick (`input.depth_mm`/`input.line_*`/`input.state`
/// -> `{ linear, angular, led_left, led_right, state }`). The authoring template
/// over [`AlvikScriptStep`](super::scripting::AlvikScriptStep), which carries the
/// source.
///
/// The script is JavaScript, run by the embedded QuickJS engine.
#[cfg(feature = "quickjs")]
#[template]
pub fn AlvikScript(script: String) -> impl Bundle {
	super::scripting::AlvikScriptStep { script }
}
