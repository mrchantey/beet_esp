//! ESP-specific scene wiring. The hardware-agnostic scene server — the bootstrap
//! HTTP meta-routes ([`SceneServer`], [`SceneStore`]), [`SpawnAction`], the
//! [`BeetSceneRoot`] marker and the [`ResetScene`] event — lives upstream in
//! [`beet::router`]'s `scene_management`. Here we add only the firmware's own
//! scene types: the [`RouteAction`] path binder, the [`ResetScene`] handlers for
//! its hardware (LEDs, and under `alvik` the robot), and the [`LedScript`]
//! authoring template.
//!
//! A pushed `.bsx` scene reads as a behaviour tree authored straight from the
//! upstream primitives — `<Repeat>`/`<Sequence>` (the generic `Repeat<()>` /
//! `Sequence<(), ()>` resolve from a bare tag), `<EndInDuration duration="50ms"/>`
//! (a delay leaf, the unit-suffixed duration coerced by beet's BSX engine), and
//! `<LedScript>`/`<AlvikScript>` (script leaves). No non-generic alias components
//! stand in for them.

#[cfg(feature = "router")]
use alloc::string::String;
use beet::exports::bevy::ecs::error::ErrorContext;
use beet::prelude::*;
use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering;

pub mod prelude {
	pub use super::EspScenePlugin;
	#[cfg(all(feature = "led", feature = "quickjs", feature = "router"))]
	pub use super::LedScript;
	#[cfg(feature = "router")]
	pub use super::RouteAction;
	#[cfg(feature = "led")]
	pub use super::reset_leds;
}

/// The firmware's scene server: the upstream [`SceneServerPlugin`], and an
/// unhandled error returning the hardware to rest through its [`ResetScene`],
/// which turns the on-board LED off. With `router`, every route, action and
/// behavior a pushed scene may name as well.
pub struct EspScenePlugin;

impl Plugin for EspScenePlugin {
	fn build(&self, app: &mut App) {
		// Return the hardware to rest on any otherwise-unhandled error instead of
		// bevy's default panic (see `reset_on_unhandled_error`). Installed here
		// rather than in `Esp32Plugin` so it rides the same `ResetScene` the scene
		// server already owns, and only when a scene stack (with hardware to stop)
		// is present.
		if app.get_error_handler().is_none() {
			app.set_error_handler(reset_on_unhandled_error);
		}
		app.add_systems(Update, trigger_reset_on_error)
			.install_types::<SceneServerPlugin>();
		#[cfg(feature = "led")]
		app.add_observer(reset_leds);
		#[cfg(feature = "router")]
		app.add_plugins(scene_vocabulary);
	}
}

/// Everything a pushed scene may name beyond its server: beet's routes, actions
/// and behaviors, and the firmware's own [`RouteAction`], [`LedScript`] and
/// `ScriptState`, the Alvik's scenes with it.
#[cfg(feature = "router")]
fn scene_vocabulary(app: &mut App) {
	app.add_plugins((RouterPlugin, SceneManagementPlugin))
		.register_type::<RouteAction>()
		// The behaviour-tree delay leaf. Registered already by `ActionPlugin`,
		// but augment its registration with `ReflectDefault` so a partial
		// `<EndInDuration duration="50ms"/>` patch (only the duration) merges
		// over `EndInDuration::default()` (value = `Outcome::PASS`) on load.
		.register_type::<EndInDuration<(), Outcome>>()
		.register_type_data::<EndInDuration<(), Outcome>, ReflectDefault>();
	// The persistent state every stateful script step threads.
	#[cfg(feature = "scripting")]
	app.register_type::<crate::scripting::ScriptState>();
	// The LED script step, carrying its own source, and the `<LedScript>`
	// authoring template over it.
	#[cfg(all(feature = "led", feature = "quickjs"))]
	app.register_type::<crate::scripting::LedScriptStep>()
		.install_types::<LedScript>();
	#[cfg(feature = "alvik")]
	app.add_plugins(crate::alvik::scenes::AlvikScenePlugin);
}

/// Generic [`ResetScene`] handler: turn every LED off and stop its fade.
/// Domain plugins add their own observers to stop their actuators (the Alvik
/// its motors).
#[cfg(feature = "led")]
pub fn reset_leds(
	_ev: On<ResetScene>,
	mut leds: Query<(Entity, &mut crate::utils::led::LedColor)>,
	mut commands: Commands,
) {
	for (entity, mut color) in &mut leds {
		color.0 = Color::BLACK;
		commands
			.entity(entity)
			.try_remove::<crate::utils::led::HueFade>();
	}
}

/// Set by [`reset_on_unhandled_error`] when the app hits an otherwise-unhandled
/// error; [`trigger_reset_on_error`] consumes it to return the hardware to rest.
/// A plain flag, not a channel, because bevy's error handler is a bare `fn` with
/// no world access.
static ERRORED: AtomicBool = AtomicBool::new(false);

/// The firmware's fallback error handler: log the error and flag it for a
/// [`ResetScene`], instead of bevy's default of panicking.
///
/// A panic mid-schedule is catastrophic on the robot: the executor halts, so no
/// system runs again and the wheels hold their last commanded speed — the robot
/// drives off. Logging and flagging a reset keeps the schedule alive (motors
/// stop, LEDs clear) and lets a `PersistentSocket` reconnect, so a stray fault
/// degrades to a safe stop instead of a runaway or a brick.
fn reset_on_unhandled_error(err: BevyError, cx: ErrorContext) {
	error!("unhandled {}: {err}; returning hardware to rest", cx.kind());
	ERRORED.store(true, Ordering::Relaxed);
}

/// Trigger one [`ResetScene`] after an unhandled error, so the hardware returns
/// to rest (motors + wheels stopped, LEDs off). Idempotent: resetting resting
/// hardware is a no-op, so a burst of errors collapses to a single reset.
fn trigger_reset_on_error(mut commands: Commands) {
	if ERRORED.swap(false, Ordering::Relaxed) {
		commands.trigger(ResetScene);
	}
}

/// `<RouteAction path="roomba">` — install a behaviour-tree route at `path`. Its
/// first child is the tree, spawned and run when the path is called (eg
/// `beet run roomba`).
///
/// Distinct from upstream's [`Route`] template (the direct-handler binder,
/// `<Route path=".." {handler}/>`): `Route` slots its markup children behind a
/// `SlotTarget`, but a behaviour-tree route needs its tree as a *direct* ECS child
/// for [`SpawnAction`] to find and run it — so this stays a plain component whose
/// markup children build as real children.
#[cfg(feature = "router")]
#[derive(Debug, Default, Component, Reflect)]
#[reflect(Component, Default)]
#[component(on_add = route_action_on_add)]
pub struct RouteAction {
	/// The route path, eg `roomba` or `drive/:dir`.
	pub path: String,
}

/// Insert `(PathPartial, SpawnAction)` from the declared path, turning the entity
/// into a scene route whose child tree runs on call.
#[cfg(feature = "router")]
fn route_action_on_add(mut world: DeferredWorld, cx: HookContext) {
	let path = world
		.entity(cx.entity)
		.get::<RouteAction>()
		.map(|route| route.path.clone())
		.unwrap_or_default();
	world
		.commands()
		.entity(cx.entity)
		.insert((PathPartial::new(&path), SpawnAction));
}

/// `<LedScript script="...">` — a behaviour-tree leaf running a
/// script LED program each tick (`input.elapsed_ms`/`input.led`/`input.state` ->
/// `({ led, state })`). The authoring template over
/// [`LedScriptStep`](crate::scripting::LedScriptStep), which carries the source,
/// so the on-board WS2812 is programmable from a pushed `.bsx`.
///
/// The script is JavaScript, run by the embedded QuickJS engine. Mirrors
/// upstream's `ScriptRoute` template (see `beet::router`).
#[cfg(all(feature = "led", feature = "quickjs", feature = "router"))]
#[template]
pub fn LedScript(script: String) -> impl Bundle {
	crate::scripting::LedScriptStep { script }
}
