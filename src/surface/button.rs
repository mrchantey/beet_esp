//! Physical buttons as the controls of a surface: a driver debounces each
//! button apart from the frame, and [`press_buttons`] gives its surface every
//! press and release since the last one, in order, so none is lost to a frame
//! that ran long.
use crate::board::Hardware;
use crate::esp32_utils::frame_pace::wake_runner;
use alloc::vec::Vec;
use beet::prelude::*;
use core::cell::RefCell;
use core::time::Duration;
use critical_section::Mutex;
use esp_hal::gpio::Event;
use esp_hal::gpio::Input;
use esp_hal::gpio::InputConfig;
use esp_hal::gpio::Io;
use esp_hal::gpio::Pull;
use esp_hal::handler;
use esp_hal::peripherals::IO_MUX;
use esp_hal::time::Instant;

/// A physical button driving a surface: its press is the [`Control`] it
/// names on that surface, ie the stick's front button is `ButtonA` on its
/// display. A driver, ie [`GpioButton`], adds its presses and releases to the
/// [`ButtonEdges`].
#[derive(Debug, Clone, PartialEq, Component, Reflect)]
#[reflect(Component)]
#[require(ButtonEdges)]
pub struct SurfaceButton {
	/// The control its presses are, by name.
	pub control: ControlName,
	/// The surface whose control it is.
	pub surface: Entity,
}

impl SurfaceButton {
	/// The button pressing `control` on `surface`.
	pub fn new(control: impl Into<ControlName>, surface: Entity) -> Self {
		Self {
			control: control.into(),
			surface,
		}
	}
}

/// The presses and releases of a [`SurfaceButton`] its surface is yet to hear
/// of, `true` a press, in the order they came.
#[derive(Debug, Default, Clone, PartialEq, Component, Reflect)]
#[reflect(Component)]
pub struct ButtonEdges(pub Vec<bool>);

/// A contact's reads made into presses and releases: a read counts once it
/// has held for [`Self::HOLD`], by the times the reads were made rather than
/// when they are taken.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Debounce {
	/// The last raw read.
	raw: bool,
	/// When the raw read last changed, since boot.
	changed_at: Duration,
	/// The last read that held.
	held: bool,
	/// How many times [`Self::held`] changed since [`Self::take`]. They
	/// alternate, so the count is the whole queue and never overflows it.
	changes: u32,
}

impl Debounce {
	/// How long a read must hold before it is a press or a release.
	pub const HOLD: Duration = Duration::from_millis(20);

	/// Records the raw read `pressed`, made at `now`.
	pub fn read(&mut self, pressed: bool, now: Duration) {
		self.settle(now);
		if pressed != self.raw {
			self.raw = pressed;
			self.changed_at = now;
		}
	}

	/// Every press and release that held by `now` and was not yet taken, in
	/// order.
	pub fn take(
		&mut self,
		now: Duration,
	) -> impl Iterator<Item = bool> + use<> {
		self.settle(now);
		let changes = core::mem::take(&mut self.changes);
		let held = self.held;
		(0..changes).rev().map(move |since| held ^ (since % 2 == 1))
	}

	/// Counts the raw read once it has held.
	fn settle(&mut self, now: Duration) {
		if self.raw != self.held
			&& now.saturating_sub(self.changed_at) >= Self::HOLD
		{
			self.held = self.raw;
			self.changes += 1;
		}
	}
}

/// The driver of a [`SurfaceButton`] on a GPIO pin, read active low with the pin's
/// pull-up, as the M5 boards wire theirs. Each edge is timed by the pin's
/// interrupt, however long the frame it falls in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct GpioButton {
	/// The pin, claimed from [`Hardware`] when the button is added.
	pub pin: u8,
}

/// The input a [`GpioButton`] reads, its index among those the interrupt
/// serves.
#[derive(Component)]
pub struct GpioInput(usize);

/// A pin the interrupt serves.
struct WatchedPin {
	input: Input<'static>,
	debounce: Debounce,
}

impl WatchedPin {
	fn read(&mut self) {
		self.debounce.read(self.input.is_low(), since_boot());
	}
}

/// Every [`GpioButton`]'s pin, process wide as its interrupt is.
static WATCHED_PINS: Mutex<RefCell<Vec<WatchedPin>>> =
	Mutex::new(RefCell::new(Vec::new()));

fn since_boot() -> Duration {
	Duration::from_micros(Instant::now().duration_since_epoch().as_micros())
}

/// Reads each pin that changed, as it changes.
#[handler]
fn read_changed_pins() {
	critical_section::with(|cs| {
		for pin in WATCHED_PINS.borrow_ref_mut(cs).iter_mut() {
			if pin.input.is_interrupt_set() {
				// cleared first, so a change after the read interrupts again
				pin.input.clear_interrupt();
				pin.read();
				wake_runner();
			}
		}
	});
}

/// Claims the pin of each [`GpioButton`] added and watches it.
pub fn attach_gpio_buttons(
	mut commands: Commands,
	added: Query<(Entity, &GpioButton), Added<GpioButton>>,
) -> Result {
	for (entity, button) in added.iter() {
		let mut input = Input::new(
			Hardware::pin(button.pin)?,
			InputConfig::default().with_pull(Pull::Up),
		);
		let index = critical_section::with(|cs| {
			let mut pins = WATCHED_PINS.borrow_ref_mut(cs);
			if pins.is_empty() {
				// SAFETY: nothing else in the firmware takes the GPIO
				// interrupt, and this sets it once, with the first pin
				Io::new(unsafe { IO_MUX::steal() })
					.set_interrupt_handler(read_changed_pins);
			}
			input.listen(Event::AnyEdge);
			pins.push(WatchedPin {
				input,
				debounce: default(),
			});
			pins.len() - 1
		});
		commands.entity(entity).insert(GpioInput(index));
	}
	Ok(())
}

/// Takes what each [`GpioInput`]'s interrupt timed into its [`ButtonEdges`].
pub fn read_gpio_buttons(mut buttons: Query<(&GpioInput, &mut ButtonEdges)>) {
	for (input, mut edges) in buttons.iter_mut() {
		let taken = critical_section::with(|cs| {
			let mut pins = WATCHED_PINS.borrow_ref_mut(cs);
			let pin = &mut pins[input.0];
			// a level the interrupt missed, ie held since before it was set
			pin.read();
			pin.debounce.take(since_boot())
		});
		// left alone while nothing is pressed, so a still page stays still
		taken.for_each(|pressed| edges.0.push(pressed));
	}
}

/// Presses and releases the control of each [`SurfaceButton`] as its
/// [`ButtonEdges`] say. A control no claim names is no entity, so its press is
/// dropped, as a key no document binds is.
pub fn press_buttons(
	mut buttons: Query<(&SurfaceButton, &mut ButtonEdges)>,
	surfaces: Query<&Controls>,
	controls: Query<&Control>,
	mut commands: Commands,
) {
	for (button, mut edges) in buttons.iter_mut() {
		if edges.0.is_empty() {
			continue;
		}
		let edges = core::mem::take(&mut edges.0);
		// what a press starts is a few frames' work, and not every button's
		// driver has an interrupt to say so
		wake_runner();
		let Some(control) = surfaces.get(button.surface).ok().and_then(|own| {
			own.iter().find(|entity| {
				controls.get(*entity).is_ok_and(|control| {
					control.name().as_str() == button.control.as_str()
				})
			})
		}) else {
			continue;
		};
		for pressed in edges {
			let value = if pressed { 1. } else { 0. };
			commands.trigger(ControlInput::new(control, value));
		}
	}
}

#[cfg(test)]
mod test {
	use super::*;
	use beet::exports::bevy::time::TimePlugin;

	/// Contact bounce is one press, a touch shorter than the hold none, and
	/// presses taken long after they were made are each there in order.
	#[beet::test]
	fn debounces_by_when_it_was_read() {
		let ms = Duration::from_millis;
		let mut button = Debounce::default();
		// bounces down, holds, bounces up
		for (at, pressed) in [
			(0, true),
			(1, false),
			(2, true),
			(40, false),
			(41, true),
			(42, false),
		] {
			button.read(pressed, ms(at));
		}
		// too short to count
		button.read(true, ms(100));
		button.read(false, ms(110));
		// a second press, still down when taken
		button.read(true, ms(200));
		button
			.take(ms(900))
			.collect::<Vec<_>>()
			.xpect_eq(vec![true, false, true]);
		button.take(ms(950)).count().xpect_eq(0);
		button.read(false, ms(1000));
		button.take(ms(1010)).count().xpect_eq(0);
		button
			.take(ms(1020))
			.collect::<Vec<_>>()
			.xpect_eq(vec![false]);
	}

	/// A pin on the header nothing is wired to, whichever board this is.
	const FREE_PIN: u8 = 8;

	/// Holds the free pin at a level through its pull, as a finger would.
	fn hold(pressed: bool) {
		let pull = if pressed { Pull::Down } else { Pull::Up };
		critical_section::with(|cs| {
			WATCHED_PINS
				.borrow_ref_mut(cs)
				.last_mut()
				.unwrap()
				.input
				.apply_config(&InputConfig::default().with_pull(pull));
		});
		esp_hal::delay::Delay::new().delay_millis(30);
	}

	/// The values the surface's control was given, in order.
	#[derive(Default, Resource)]
	struct Heard(Vec<f32>);

	/// Three presses made within one long frame are three presses to the
	/// surface.
	#[beet::test]
	fn a_long_frame_loses_no_press() {
		let mut app = App::new();
		app.add_plugins(TimePlugin)
			.add_systems(PreUpdate, attach_gpio_buttons)
			.add_systems(Update, (read_gpio_buttons, press_buttons).chain());
		app.init_resource::<Heard>().add_observer(
			|ev: On<ControlInput>, mut heard: ResMut<Heard>| {
				heard.0.push(ev.value)
			},
		);
		let world = app.world_mut();
		let surface = world.spawn_empty().id();
		world.spawn((Control::new("Free"), ControlOf(surface)));
		world.spawn((SurfaceButton::new("Free", surface), GpioButton {
			pin: FREE_PIN,
		}));
		app.update();
		// the frame that runs long
		for _ in 0..3 {
			hold(true);
			hold(false);
		}
		app.update();
		app.world()
			.resource::<Heard>()
			.0
			.clone()
			.xpect_eq(vec![1., 0., 1., 0., 1., 0.]);
	}
}
