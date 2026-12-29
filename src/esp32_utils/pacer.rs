//! The runner's half of a [`FramePace`]: when its next frame is due.
use super::frame_pace::FramePace;
use super::frame_pace::WAKE;
use core::time::Duration;
use embassy_futures::select::Either;
use embassy_futures::select::select;

/// What the runner does until its next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rest {
	/// Rests this long whatever happens.
	For(Duration),
	/// Rests this long or until [`wake_runner`](super::frame_pace::wake_runner).
	UntilWoken(Duration),
}

/// Follows a [`FramePace`] from frame to frame.
#[derive(Debug, Default)]
pub struct Pacer {
	/// The frames still to run back to back.
	busy: u32,
	/// Whether something ended the last wait.
	was_woken: bool,
}

impl Pacer {
	/// The frames run back to back once woken, more than a press takes to run
	/// its script, write its record and paint it.
	pub const BUSY_FRAMES: u32 = 8;
	/// The rest between them, which lets the radio's and the server's tasks
	/// run.
	pub const BREATH: Duration = Duration::from_millis(1);

	/// Resolves when the next frame is due. A wake is held until it is seen, so
	/// one that comes between this looking for it and waiting ends the wait, and
	/// a missed one would cost no more than the pace's own rest.
	#[cfg(feature = "device")]
	pub async fn next_frame(&mut self, pace: FramePace) {
		let was_woken =
			core::mem::take(&mut self.was_woken) | WAKE.try_take().is_some();
		let rest = self.rest(pace, was_woken);
		let (Rest::For(length) | Rest::UntilWoken(length)) = rest;
		let timer = embassy_time::Timer::after(
			embassy_time::Duration::from_micros(length.as_micros() as u64),
		);
		self.wait(rest, timer).await;
	}

	/// Waits out `rest`, whose length `timer` is.
	async fn wait(&mut self, rest: Rest, timer: impl Future<Output = ()>) {
		match rest {
			Rest::For(_) => timer.await,
			Rest::UntilWoken(_) => {
				self.was_woken = matches!(
					select(WAKE.wait(), timer).await,
					Either::First(())
				);
			}
		}
	}

	/// The rest after a frame, `was_woken` where something woke the runner
	/// since the last.
	fn rest(&mut self, pace: FramePace, was_woken: bool) -> Rest {
		if was_woken {
			self.busy = Self::BUSY_FRAMES;
		}
		match pace {
			FramePace::Steady(rest) => Rest::For(rest),
			FramePace::Reactive(_) if self.busy > 0 => {
				self.busy -= 1;
				Rest::For(Self::BREATH)
			}
			FramePace::Reactive(idle) => Rest::UntilWoken(idle),
		}
	}
}

#[cfg(test)]
mod test {
	use super::*;
	use crate::esp32_utils::frame_pace::wake_runner;
	use beet::prelude::*;

	#[beet::test]
	fn a_reactive_runner_waits_until_woken() {
		let idle = Duration::from_millis(100);
		let pace = FramePace::Reactive(idle);
		let mut pacer = Pacer::default();
		pacer.rest(pace, false).xpect_eq(Rest::UntilWoken(idle));
		pacer.rest(pace, true).xpect_eq(Rest::For(Pacer::BREATH));
		for _ in 1..Pacer::BUSY_FRAMES {
			pacer.rest(pace, false).xpect_eq(Rest::For(Pacer::BREATH));
		}
		pacer.rest(pace, false).xpect_eq(Rest::UntilWoken(idle));
		// a steady one minds neither
		let steady = Duration::from_millis(20);
		pacer
			.rest(FramePace::Steady(steady), true)
			.xpect_eq(Rest::For(steady));
	}

	/// A wake that comes once the runner has decided to wait, before it does,
	/// ends the wait, and where none ever comes its timer does.
	#[beet::test]
	fn a_late_wake_is_not_lost() {
		use core::future::pending;
		use core::future::ready;
		use embassy_futures::poll_once;
		let pace = FramePace::Reactive(Duration::from_millis(100));
		let mut pacer = Pacer::default();
		WAKE.reset();
		let rest = pacer.rest(pace, false);
		poll_once(pacer.wait(rest, pending()))
			.is_ready()
			.xpect_false();
		let rest = pacer.rest(pace, false);
		wake_runner();
		poll_once(pacer.wait(rest, pending()))
			.is_ready()
			.xpect_true();
		// and the frames it asks for follow
		pacer.was_woken.xpect_true();
		poll_once(pacer.wait(rest, ready(())))
			.is_ready()
			.xpect_true();
		pacer.was_woken.xpect_false();
	}
}
