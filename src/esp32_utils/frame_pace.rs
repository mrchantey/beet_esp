//! When the runner starts the next frame: a [`FramePace`] a board's plugin
//! chooses, and [`wake_runner`] for whatever a waiting one must not wait for.
use beet::prelude::*;
use core::time::Duration;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

/// How the runner paces the schedule, read after each frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Resource, Reflect)]
#[reflect(Resource)]
pub enum FramePace {
	/// Rests this long after every frame, for a board whose systems count on
	/// being run, ie a robot's.
	Steady(Duration),
	/// Runs frames back to back while something is happening and otherwise
	/// waits this long for the next, or until [`wake_runner`]: a board showing
	/// a page, which moves only when something moves it.
	Reactive(Duration),
}

impl Default for FramePace {
	fn default() -> Self { Self::Steady(Duration::from_millis(20)) }
}

/// Raised by [`wake_runner`] until the runner sees it.
pub(super) static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Has a [`FramePace::Reactive`] runner start its next frame now, ie for a
/// button's interrupt, a request or a timer. Callable from an interrupt.
pub fn wake_runner() { WAKE.signal(()); }
