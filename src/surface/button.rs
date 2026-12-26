//! Physical buttons as the controls of a surface: a driver writes each read,
//! [`debounce_buttons`] keeps the reads that hold, and a held change presses
//! or releases the [`Control`] the button names.
use crate::board::Hardware;
use beet::prelude::*;
use core::time::Duration;
use esp_hal::gpio::Input;
use esp_hal::gpio::InputConfig;
use esp_hal::gpio::Pull;

/// A physical button driving a surface: its press is the [`Control`] it
/// names on that surface, ie the stick's front button is `ButtonA` on its
/// display. A driver, ie [`GpioButton`], writes its raw reads to the
/// [`ButtonReading`].
#[derive(Debug, Clone, PartialEq, Component, Reflect)]
#[reflect(Component)]
#[require(ButtonReading)]
pub struct SurfaceButton {
	/// The control its presses are, by name.
	pub control: ControlName,
	/// The surface whose control it is.
	pub surface: Entity,
}

impl SurfaceButton {
	/// How long a read must hold before it is a press or a release.
	pub const DEBOUNCE: Duration = Duration::from_millis(20);

	/// The button pressing `control` on `surface`.
	pub fn new(control: impl Into<ControlName>, surface: Entity) -> Self {
		Self {
			control: control.into(),
			surface,
		}
	}
}

/// What a [`SurfaceButton`]'s driver last read and what held long enough to count.
#[derive(Debug, Default, Clone, Copy, PartialEq, Component, Reflect)]
#[reflect(Component)]
pub struct ButtonReading {
	/// The last raw read.
	raw: bool,
	/// When the raw read last changed, as the world's elapsed time.
	changed_at: Duration,
	/// The debounced state, the control's last edge.
	pressed: bool,
}

impl ButtonReading {
	/// Records the raw read `pressed` at `now`.
	pub fn read(&mut self, pressed: bool, now: Duration) {
		if pressed != self.raw {
			self.raw = pressed;
			self.changed_at = now;
		}
	}

	/// The debounced state.
	pub fn pressed(&self) -> bool { self.pressed }
}

/// The driver of a [`SurfaceButton`] on a GPIO pin, read active low with the pin's
/// pull-up, as the M5 boards wire theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct GpioButton {
	/// The pin, claimed from [`Hardware`] when the button is added.
	pub pin: u8,
}

/// The input a [`GpioButton`] reads, claimed from [`Hardware`].
#[derive(Component)]
pub struct GpioInput(Input<'static>);

/// Claims the pin of each [`GpioButton`] added.
pub fn attach_gpio_buttons(
	mut commands: Commands,
	added: Query<(Entity, &GpioButton), Added<GpioButton>>,
) -> Result {
	for (entity, button) in added.iter() {
		let pin = Hardware::pin(button.pin)?;
		let input = Input::new(pin, InputConfig::default().with_pull(Pull::Up));
		commands.entity(entity).insert(GpioInput(input));
	}
	Ok(())
}

/// Reads each [`GpioInput`] into its [`ButtonReading`].
pub fn read_gpio_buttons(
	time: Res<Time>,
	mut buttons: Query<(&GpioInput, &mut ButtonReading)>,
) {
	for (input, mut reading) in buttons.iter_mut() {
		reading.read(input.0.is_low(), time.elapsed());
	}
}

/// Presses or releases the control of each [`SurfaceButton`] whose raw read held
/// for [`SurfaceButton::DEBOUNCE`]. A control no claim names is no entity, so its
/// press is dropped, as a key no document binds is.
pub fn debounce_buttons(
	time: Res<Time>,
	mut buttons: Query<(&SurfaceButton, &mut ButtonReading)>,
	surfaces: Query<&Controls>,
	controls: Query<&Control>,
	mut commands: Commands,
) {
	let now = time.elapsed();
	for (button, mut reading) in buttons.iter_mut() {
		if reading.raw == reading.pressed
			|| now.saturating_sub(reading.changed_at) < SurfaceButton::DEBOUNCE
		{
			continue;
		}
		reading.pressed = reading.raw;
		let Some(control) = surfaces.get(button.surface).ok().and_then(|own| {
			own.iter().find(|entity| {
				controls.get(*entity).is_ok_and(|control| {
					control.name().as_str() == button.control.as_str()
				})
			})
		}) else {
			continue;
		};
		let value = if reading.pressed { 1. } else { 0. };
		commands.trigger(ControlInput::new(control, value));
	}
}
