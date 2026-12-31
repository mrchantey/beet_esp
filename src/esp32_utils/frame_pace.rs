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
	/// Starts the next frame where the last left one due, ie by a
	/// [`RequestFrame`] or a task it woke, and otherwise waits this long for
	/// it, or until [`wake_runner`]: a board showing a page, which moves only
	/// when something moves it.
	Reactive(Duration),
}

impl Default for FramePace {
	fn default() -> Self { Self::Steady(Duration::from_millis(20)) }
}

/// What the runner does until its next frame.
// only a device runs frames, and the host tests when they are due
#[cfg(any(test, feature = "device"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rest {
	/// Rests this long whatever happens.
	For(Duration),
	/// Rests this long or until [`wake_runner`].
	UntilWoken(Duration),
}

#[cfg(any(test, feature = "device"))]
impl FramePace {
	/// The rest between a frame and one it left due, which lets the radio's
	/// and the server's tasks run.
	pub const BREATH: Duration = Duration::from_millis(1);

	/// Resolves when the next frame is due, `is_due` where the last left one so.
	/// A wake is held until it is seen, so one that comes between this looking
	/// for it and waiting ends the wait.
	#[cfg(feature = "device")]
	pub(crate) async fn next_frame(self, is_due: bool) {
		let rest = self.rest(is_due | WAKE.try_take().is_some());
		let (Rest::For(length) | Rest::UntilWoken(length)) = rest;
		let timer = embassy_time::Timer::after(
			embassy_time::Duration::from_micros(length.as_micros() as u64),
		);
		rest.wait(timer).await;
	}

	/// The rest after a frame, `is_due` where another is wanted.
	fn rest(self, is_due: bool) -> Rest {
		match self {
			Self::Steady(rest) => Rest::For(rest),
			Self::Reactive(_) if is_due => Rest::For(Self::BREATH),
			Self::Reactive(idle) => Rest::UntilWoken(idle),
		}
	}
}

#[cfg(any(test, feature = "device"))]
impl Rest {
	/// Waits it out, its length `timer`'s.
	async fn wait(self, timer: impl Future<Output = ()>) {
		match self {
			Self::For(_) => timer.await,
			Self::UntilWoken(_) => {
				embassy_futures::select::select(WAKE.wait(), timer).await;
			}
		}
	}
}

/// Raised by [`wake_runner`] until the runner sees it.
static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Has a [`FramePace::Reactive`] runner start its next frame now, ie for a
/// button's interrupt, a request or a timer. Callable from an interrupt.
pub fn wake_runner() { WAKE.signal(()); }

/// Drops a wake the update about to run answers.
#[cfg(feature = "device")]
pub(crate) fn clear_wake() { WAKE.reset(); }

#[cfg(test)]
mod test {
	use super::*;

	#[beet::test]
	fn a_reactive_runner_rests_unless_a_frame_is_due() {
		let idle = Duration::from_millis(100);
		let pace = FramePace::Reactive(idle);
		pace.rest(false).xpect_eq(Rest::UntilWoken(idle));
		pace.rest(true).xpect_eq(Rest::For(FramePace::BREATH));
		// a steady one minds neither
		let steady = Duration::from_millis(20);
		FramePace::Steady(steady)
			.rest(true)
			.xpect_eq(Rest::For(steady));
	}

	/// A wake that comes once the runner has decided to wait, before it does,
	/// ends the wait, and where none ever comes its timer does.
	#[beet::test]
	fn a_late_wake_is_not_lost() {
		use core::future::pending;
		use core::future::ready;
		use embassy_futures::poll_once;
		WAKE.reset();
		let rest = FramePace::Reactive(Duration::from_millis(100)).rest(false);
		poll_once(rest.wait(pending())).is_ready().xpect_false();
		wake_runner();
		poll_once(rest.wait(pending())).is_ready().xpect_true();
		poll_once(rest.wait(ready(()))).is_ready().xpect_true();
	}
}
