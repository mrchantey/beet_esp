//! A finger on a surface's glass: a touch controller read by a timer's
//! interrupt, so no tap is lost to a frame that ran long, and told to its
//! surface each change in order as a [`Touch`], which its [`Finger`] makes a
//! tap or a scroll of.
use crate::board::I2cDriver;
use crate::esp32_utils::frame_pace::wake_runner;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use beet::exports::bevy::math::UVec2;
use beet::prelude::*;
use core::cell::RefCell;
use critical_section::Mutex;
use esp_hal::Blocking;
use esp_hal::handler;
use esp_hal::peripherals::TIMG1;
use esp_hal::time::Duration;
use esp_hal::timer::PeriodicTimer;
use esp_hal::timer::timg::TimerGroup;

/// A finger's change on the glass of a surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EntityEvent)]
pub struct Touch {
	/// The surface touched.
	#[event_target]
	pub surface: Entity,
	/// Where the finger is on it, in its pixels, `None` once lifted.
	pub position: Option<UVec2>,
}

impl Touch {
	/// A finger at `position`, or lifted, its surface deferred.
	pub fn new(position: Option<UVec2>) -> impl FnOnce(Entity) -> Self {
		move |surface| Self { surface, position }
	}
}

/// A FocalTech FT6336U touch controller, a child of its
/// [`I2cBus`](crate::board::I2cBus). Its first finger alone is a pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct Ft6336u {
	/// The surface behind the glass, whose pixels it counts in.
	pub surface: Entity,
}

impl Ft6336u {
	/// The controller's I2C address.
	pub const ADDRESS: u8 = 0x38;
	/// How many fingers are down, then the first's position, two bytes an
	/// axis, their low twelve bits.
	const FINGERS: u8 = 0x02;

	/// The first finger's position from the five bytes at
	/// [`FINGERS`](Self::FINGERS), `None` for no finger, or for a count past
	/// the two it follows, what it answers while starting.
	fn position(bytes: [u8; 5]) -> Option<UVec2> {
		let axis = |high: u8, low: u8| ((high & 0x0F) as u32) << 8 | low as u32;
		matches!(bytes[0] & 0x0F, 1 | 2).then(|| {
			UVec2::new(axis(bytes[1], bytes[2]), axis(bytes[3], bytes[4]))
		})
	}
}

/// A finger's changes since they were last taken, in order.
#[derive(Debug)]
struct TouchChanges {
	/// The last read.
	last: Option<UVec2>,
	changes: VecDeque<Option<UVec2>>,
	/// Whether the newest change is a move, which the next move replaces, so
	/// a finger held down through a long frame never fills the queue.
	moving: bool,
}

impl Default for TouchChanges {
	fn default() -> Self {
		Self {
			last: None,
			changes: VecDeque::with_capacity(Self::CAPACITY),
			moving: false,
		}
	}
}

impl TouchChanges {
	/// Twenty taps, more than a finger makes in the longest frame. A change
	/// that finds it full waits for the next read.
	const CAPACITY: usize = 60;

	/// Records a read of the glass, answering whether it changed anything.
	fn read(&mut self, position: Option<UVec2>) -> bool {
		if position == self.last {
			return false;
		}
		let is_move = position.is_some() && self.last.is_some();
		if is_move && self.moving {
			self.changes.pop_back();
		} else if self.changes.len() == Self::CAPACITY {
			return false;
		}
		self.changes.push_back(position);
		self.moving = is_move;
		self.last = position;
		true
	}

	/// Every change since this was last called.
	fn take(&mut self) -> Vec<Option<UVec2>> {
		self.moving = false;
		self.changes.drain(..).collect()
	}
}

/// A controller the timer's interrupt reads.
struct WatchedGlass {
	driver: I2cDriver,
	changes: TouchChanges,
	/// The last read that failed, taken to be logged.
	error: Option<BevyError>,
}

impl WatchedGlass {
	fn read(&mut self) {
		let mut bytes = [0u8; 5];
		match self
			.driver
			.chip(Ft6336u::ADDRESS)
			.read(Ft6336u::FINGERS, &mut bytes)
		{
			Ok(()) => {
				if self.changes.read(Ft6336u::position(bytes)) {
					wake_runner();
				}
			}
			Err(err) => self.error = Some(err),
		}
	}
}

/// Every [`Ft6336u`] read and the timer reading them, process wide as its
/// interrupt is.
static WATCHED_GLASS: Mutex<RefCell<Vec<WatchedGlass>>> =
	Mutex::new(RefCell::new(Vec::new()));
static TIMER: Mutex<RefCell<Option<PeriodicTimer<'static, Blocking>>>> =
	Mutex::new(RefCell::new(None));
/// How often the glass is read, about as often as its controller scans it.
const PERIOD: Duration = Duration::from_millis(10);

/// The controller a [`Ft6336u`] is, its index among those the interrupt reads.
#[derive(Component)]
pub struct WatchedTouch(usize);

/// Reads every controller.
#[handler]
fn read_glass() {
	critical_section::with(|cs| {
		if let Some(timer) = TIMER.borrow_ref_mut(cs).as_mut() {
			timer.clear_interrupt();
		}
		WATCHED_GLASS
			.borrow_ref_mut(cs)
			.iter_mut()
			.for_each(WatchedGlass::read);
	});
}

/// Has the timer read each [`Ft6336u`] added, its bus up.
pub fn attach_touch_controllers(
	mut commands: Commands,
	added: Query<(Entity, &ChildOf), Added<Ft6336u>>,
	buses: Query<&I2cDriver>,
) -> Result {
	for (entity, bus) in added.iter() {
		let glass = WatchedGlass {
			driver: *buses.get(bus.parent())?,
			changes: default(),
			error: None,
		};
		let index = critical_section::with(|cs| {
			let mut watched = WATCHED_GLASS.borrow_ref_mut(cs);
			watched.push(glass);
			watched.len() - 1
		});
		commands.entity(entity).insert(WatchedTouch(index));
		if index == 0 {
			start_timer()?;
		}
	}
	OK
}

/// Starts the interrupt, with the first controller.
fn start_timer() -> Result {
	// SAFETY: nothing else in the firmware takes this timer group, and this
	// takes it once
	let group = TimerGroup::new(unsafe { TIMG1::steal() });
	let mut timer = PeriodicTimer::new(group.timer0);
	timer.set_interrupt_handler(read_glass);
	timer
		.start(PERIOD)
		.map_err(|err| bevyhow!("the touch timer: {err:?}"))?;
	critical_section::with(|cs| {
		let mut held = TIMER.borrow_ref_mut(cs);
		held.insert(timer).listen();
	});
	OK
}

/// Tells each [`Ft6336u`]'s surface what the interrupt read of its glass.
pub fn read_touch_controllers(
	controllers: Query<(&Ft6336u, &WatchedTouch)>,
	mut commands: Commands,
) {
	for (controller, watched) in controllers.iter() {
		let (changes, error) = critical_section::with(|cs| {
			let mut glass = WATCHED_GLASS.borrow_ref_mut(cs);
			let glass = &mut glass[watched.0];
			(glass.changes.take(), glass.error.take())
		});
		if let Some(err) = error {
			warn!("touch: {err}");
		}
		for position in changes {
			commands
				.entity(controller.surface)
				.trigger(Touch::new(position));
		}
	}
}

/// Observer: moves the [`Finger`] of the surface touched.
pub fn point_by_touch(
	ev: On<Touch>,
	mut fingers: Query<(&mut Finger, &SurfaceMetrics)>,
	mut pointer: PointerWriter,
) -> Result {
	let Touch { surface, position } = *ev.event();
	// what it starts is a few frames' work
	wake_runner();
	let (mut finger, metrics) = fingers.get_mut(surface)?;
	finger.touch(
		surface,
		metrics,
		position.map(|position| position.as_vec2()),
		&mut pointer,
	);
	OK
}

#[cfg(test)]
mod test {
	use super::*;

	/// Every tap between two frames is kept, in order, and a finger's moves
	/// come to its last.
	#[beet::test]
	fn a_long_frame_loses_no_tap() {
		let at = |x: u32| Some(UVec2::new(x, 5));
		let mut changes = TouchChanges::default();
		for read in [None, at(1), at(1), None, at(2), at(3), at(4), None] {
			changes.read(read);
		}
		changes
			.take()
			.xpect_eq(vec![at(1), None, at(2), at(4), None]);
		changes.take().is_empty().xpect_true();
		// a finger held through many frames
		for index in 0..500 {
			changes.read(at(index));
		}
		changes.take().xpect_eq(vec![at(0), at(499)]);
	}
}
