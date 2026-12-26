//! A board's screen and buttons as a beet surface: a display showing a
//! [`PixelBuffer`](beet::prelude::PixelBuffer), and buttons pressing its
//! controls, so a document claims them through the cascade as it claims a
//! keyboard's keys.
mod button;
pub use button::*;
mod pixel_display;
use beet::prelude::material::MaterialStylePlugin;
use beet::prelude::*;
pub use pixel_display::*;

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
		.add_systems(Update, (read_gpio_buttons, debounce_buttons).chain())
		.add_systems(PostParseTree, flush_pixel_displays.after(PixelRenderSet));
		#[cfg(feature = "scripting")]
		app.install_types::<ClickScriptPlugin>();
	}
}
