//! The page a display shows: all of a surface that needs no chip.
use beet::prelude::material::MaterialStylePlugin;
use beet::prelude::*;

/// A page of pixels in the Material theme, painted each frame after
/// [`Update`], with focus, the input model, and the records and event scripts
/// a document binds. `SurfacePlugin` puts it on a board's display.
#[derive(Default)]
pub struct PagePlugin;

impl Plugin for PagePlugin {
	fn build(&self, app: &mut App) {
		app.install_types::<(
			PixelPlugin,
			RealtimeParsePlugin,
			FocusPlugin,
			MaterialStylePlugin,
			RecordPlugin,
		)>();
		// a pointer, and what a page needs to be used by one
		#[cfg(feature = "pointer")]
		app.install_types::<SurfaceInputPlugin>();
		#[cfg(feature = "scripting")]
		app.install_types::<EventScriptPlugin>();
		// building an engine is a third of what a press takes
		#[cfg(feature = "quickjs")]
		app.install_types::<SpareEnginePlugin>();
	}
}
