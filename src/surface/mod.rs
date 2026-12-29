//! A board's screen and buttons as a beet surface: a display showing a
//! [`PixelBuffer`](beet::prelude::PixelBuffer), buttons pressing its controls,
//! so a document claims them through the cascade as it claims a keyboard's
//! keys, and a finger on its glass the page's pointer.
mod button;
pub use button::*;
#[cfg(all(test, feature = "scene_server", feature = "quickjs"))]
pub(crate) mod counter_test;
mod pixel_display;
mod pixel_display_model;
#[cfg(feature = "touch")]
mod touch;
use crate::esp32_utils::frame_pace::wake_runner;
use beet::prelude::material::MaterialStylePlugin;
use beet::prelude::*;
pub use pixel_display::*;
pub use pixel_display_model::*;
#[cfg(feature = "touch")]
pub use touch::*;

/// A board's surfaces: the pixel surface painted each frame after
/// [`Update`] in the Material theme, focus and the input model, the records
/// and click scripts a document binds, its [`SpiPixelDisplay`]s brought up
/// and flushed, and its [`SurfaceButton`]s read. A board's plugin adds its own parts
/// and bindings beside it.
pub struct SurfacePlugin;

impl Plugin for SurfacePlugin {
	fn build(&self, app: &mut App) {
		app.install_types::<(
			PixelPlugin,
			RealtimeParsePlugin,
			FocusPlugin,
			MaterialStylePlugin,
			RecordPlugin,
		)>()
		.insert_non_send(PixelDisplayDrivers::default())
		.add_systems(PreUpdate, (attach_gpio_buttons, attach_pixel_displays))
		// before the frame's scripts are served, so a press is shown by the
		// frame that hears it
		.add_systems(
			PreUpdate,
			(read_gpio_buttons, press_buttons)
				.chain()
				.after(attach_gpio_buttons)
				.before(async_world_sync_point::<BeetAsyncSyncPoint>),
		)
		.add_systems(PostParseTree, flush_pixel_displays.after(PixelRenderSet))
		.add_systems(Last, run_transitions);
		#[cfg(feature = "scripting")]
		app.install_types::<ClickScriptPlugin>();
		// building an engine is a third of what a press takes
		#[cfg(feature = "quickjs")]
		app.install_types::<SpareEnginePlugin>();
	}
}

/// Keeps a reactive runner's frames coming while a style is still moving.
fn run_transitions(transitions: Query<&VisualTransition>) {
	if transitions.iter().any(VisualTransition::is_animating) {
		wake_runner();
	}
}

/// A board's surface under a finger: [`SurfacePlugin`] with the pointer and
/// what a page needs to be used by one ([`SurfaceInputPlugin`]), told of by
/// each touch controller on the board's I2C bus.
#[cfg(feature = "touch")]
pub struct TouchPlugin;

#[cfg(feature = "touch")]
impl Plugin for TouchPlugin {
	fn build(&self, app: &mut App) {
		app.add_plugins(SurfacePlugin)
			.install_types::<SurfaceInputPlugin>()
			.add_observer(point_by_touch)
			.add_systems(
				PreUpdate,
				(
					attach_touch_controllers,
					read_touch_controllers.in_set(DriverInputSet),
				),
			);
	}
}
