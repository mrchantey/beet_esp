//! The M5PM1, the power chip of the M5StickS3: its rails, battery and
//! power button, over I2C.
//!
//! Registers are from M5Stack's own driver header,
//! <https://github.com/m5stack/M5PM1/blob/HEAD/src/M5PM1.h>.
use crate::board::Hardware;
use crate::surface::ButtonEdges;
use alloc::vec;
use alloc::vec::Vec;
use beet::prelude::*;
use core::time::Duration;
use esp_hal::Blocking;
use esp_hal::delay::Delay;
use esp_hal::i2c::master::I2c;
use esp_hal::peripherals::I2C0;
use esp_hal::time::Rate;

/// An M5PM1 on the I2C0 bus, as a board declares it: [`attach_power_chips`]
/// brings it up, raising the display's rail and taking the power button as
/// input, and [`read_power_chips`] keeps its components current.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
#[require(PowerSources, BatteryVoltage)]
pub struct M5Pm1 {
	/// The bus' data pin.
	pub sda: u8,
	/// The bus' clock pin.
	pub scl: u8,
	/// The chip's GPIO powering the display, raised at bring up.
	pub display_rail: Option<u8>,
}

/// The power button of the board's [`M5Pm1`], its state read from the
/// chip's `BTN_STATUS`, which remembers one press until it is read, so a click
/// inside a long frame is still a click, two of them one. It is a [`SurfaceButton`](crate::surface::SurfaceButton)'s driver. Its
/// clicks are patterns of those edges: the chip's own click events never
/// arrive without an IRQ pin, which the M5StickS3 wires none of.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct Pm1PowerButton;

/// The rails the chip sees powered, from its `PWR_SRC` bitmap: more than
/// one at once, ie USB with the battery behind it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct PowerSources {
	/// 5VIN, the USB port.
	pub usb: bool,
	/// 5VINOUT, the bidirectional port, never set while its boost is on.
	pub port: bool,
	/// The VBAT node, the battery's rail rather than its presence.
	pub battery: bool,
}

/// The battery's voltage as the chip reads it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct BatteryVoltage {
	/// Millivolts.
	pub millivolts: u16,
}

/// The M5PM1's driver, a non-send resource as its I2C driver is `!Send`.
pub struct Pm1 {
	i2c: I2c<'static, Blocking>,
	/// The chip's entity.
	chip: Entity,
	/// Whether the power button was down when last read.
	button_down: bool,
	/// When the slow readings were last taken.
	last_status: Option<Duration>,
}

impl Pm1 {
	/// The chip's I2C address.
	pub const ADDRESS: u8 = 0x6E;
	/// The device id register, then the model, hardware and firmware
	/// revisions.
	pub const DEVICE_ID: u8 = 0x00;
	/// The powered rails, bit 0 USB, bit 1 the port, bit 2 the battery.
	pub const PWR_SRC: u8 = 0x04;
	/// Disables the chip's I2C idle sleep when written `0x00`.
	pub const I2C_CFG: u8 = 0x09;
	/// A command, its key `0xA` in the high nibble: `0x2` in the low a
	/// reboot, `0x3` the ESP32's download mode.
	pub const SYS_CMD: u8 = 0x0C;
	/// A bit per pin, set for output.
	pub const GPIO_MODE: u8 = 0x10;
	/// A bit per pin, the output level.
	pub const GPIO_OUT: u8 = 0x11;
	/// A bit per pin, set for open drain.
	pub const GPIO_DRV: u8 = 0x13;
	/// Two bits per pin for pins 0 to 3, `00` selecting plain GPIO.
	pub const GPIO_FUNC0: u8 = 0x16;
	/// The battery voltage in millivolts, low byte first.
	pub const VBAT_L: u8 = 0x22;
	/// Bit 0 the power button's live state, bit 7 set by any press until
	/// read.
	pub const BTN_STATUS: u8 = 0x48;
	/// Bit 0 disables the power button's single click reboot. Bit 7 locks
	/// out download mode, recoverable only over JTAG, and is never set here.
	pub const BTN_CFG_1: u8 = 0x49;
	/// Bit 0 disables the power button's double click shutdown.
	pub const BTN_CFG_2: u8 = 0x4A;
	/// How often the rails and battery are read.
	pub const STATUS_PERIOD: Duration = Duration::from_secs(1);

	/// Reads a register, retrying while the chip wakes from idle sleep.
	pub fn read8(&mut self, reg: u8) -> Result<u8> {
		let mut buf = [0u8];
		let mut attempts = 0;
		loop {
			match self.i2c.write_read(Self::ADDRESS, &[reg], &mut buf) {
				Ok(()) => return Ok(buf[0]),
				Err(_) if attempts < 10 => {
					attempts += 1;
					Delay::new().delay_millis(20);
				}
				Err(err) => bevybail!("pm1 read {reg:#04x}: {err:?}"),
			}
		}
	}

	/// Writes a register.
	pub fn write8(&mut self, reg: u8, value: u8) -> Result {
		self.i2c
			.write(Self::ADDRESS, &[reg, value])
			.map_err(|err| bevyhow!("pm1 write {reg:#04x}: {err:?}"))
	}

	fn update8(&mut self, reg: u8, func: impl FnOnce(u8) -> u8) -> Result {
		let value = self.read8(reg)?;
		self.write8(reg, func(value))
	}

	/// Raises the chip's GPIO `pin` as a push-pull output held high, as
	/// M5GFX powers the M5StickS3's display.
	pub fn raise_rail(&mut self, pin: u8) -> Result {
		self.update8(Self::GPIO_FUNC0, |value| value & !(0b11 << (pin * 2)))?;
		self.update8(Self::GPIO_MODE, |value| value | 1 << pin)?;
		self.update8(Self::GPIO_DRV, |value| value & !(1 << pin))?;
		self.update8(Self::GPIO_OUT, |value| value | 1 << pin)
	}

	/// Turns the power button's click reboot and double click shutdown off,
	/// so its presses reach the firmware. Written every boot, since the chip
	/// keeps the registers across an ESP32 reset and nothing else may be
	/// assumed of them.
	pub fn power_button_as_input(&mut self) -> Result {
		self.update8(Self::BTN_CFG_1, |value| value & 0b0111_1111 | 1)?;
		self.update8(Self::BTN_CFG_2, |value| value | 1)
	}

	/// The power button's presses and releases since the last read.
	pub fn power_button(&mut self) -> Result<Vec<bool>> {
		let status = self.read8(Self::BTN_STATUS)?;
		let was_down =
			core::mem::replace(&mut self.button_down, status & 1 == 1);
		Self::button_edges(was_down, status).xok()
	}

	/// What the button did to go from `was_down` to `status`, whose bit 7 says
	/// a press began since the last read.
	fn button_edges(was_down: bool, status: u8) -> Vec<bool> {
		match (was_down, status & 0x80 != 0, status & 1 == 1) {
			(false, _, true) => vec![true],
			(false, true, false) => vec![true, false],
			(false, false, false) | (true, false, true) => vec![],
			(true, false, false) => vec![false],
			(true, true, true) => vec![false, true],
			(true, true, false) => vec![false, true, false],
		}
	}

	/// The powered rails.
	pub fn power_sources(&mut self) -> Result<PowerSources> {
		let bits = self.read8(Self::PWR_SRC)?;
		Ok(PowerSources {
			usb: bits & 0b001 != 0,
			port: bits & 0b010 != 0,
			battery: bits & 0b100 != 0,
		})
	}

	/// The battery's voltage.
	pub fn battery_voltage(&mut self) -> Result<BatteryVoltage> {
		let low = self.read8(Self::VBAT_L)?;
		let high = self.read8(Self::VBAT_L + 1)?;
		Ok(BatteryVoltage {
			millivolts: u16::from_le_bytes([low, high]),
		})
	}

	/// Reboots the stick, as a click of its power button does by default.
	pub fn reboot(&mut self) -> Result { self.write8(Self::SYS_CMD, 0xA2) }

	/// Reboots the ESP32 into its ROM download mode, which holds the
	/// boot pin low until the power button is clicked. A click then reboots
	/// nothing where [`Self::BTN_CFG_1`] says so, and a probe's reset never
	/// reads the pin again, so what starts the firmware is a watchdog reset:
	/// `espflash board-info --after watchdog-reset`.
	pub fn download_mode(&mut self) -> Result {
		self.write8(Self::SYS_CMD, 0xA3)
	}
}

/// Brings up each [`M5Pm1`] added: claims its bus, wakes it, raises its
/// display's rail and takes the power button as input.
pub fn attach_power_chips(world: &mut World) -> Result {
	let added = world
		.query_filtered::<(Entity, &M5Pm1), Added<M5Pm1>>()
		.iter(world)
		.map(|(entity, chip)| (entity, *chip))
		.collect::<Vec<_>>();
	for (entity, chip) in added {
		let i2c = I2c::new(
			Hardware::bus::<I2C0<'static>>()?,
			esp_hal::i2c::master::Config::default()
				.with_frequency(Rate::from_khz(100)),
		)?
		.with_sda(Hardware::pin(chip.sda)?)
		.with_scl(Hardware::pin(chip.scl)?);
		let mut pm1 = Pm1 {
			i2c,
			chip: entity,
			button_down: false,
			last_status: None,
		};
		let id = pm1.read8(Pm1::DEVICE_ID)?;
		info!("pm1: device id {id:#04x}");
		pm1.write8(Pm1::I2C_CFG, 0x00)?;
		if let Some(pin) = chip.display_rail {
			pm1.raise_rail(pin)?;
		}
		pm1.power_button_as_input()?;
		world.insert_non_send(pm1);
	}
	Ok(())
}

/// Reads the power button each frame, and the rails and battery every
/// [`Pm1::STATUS_PERIOD`], into the chip's components.
pub fn read_power_chips(
	time: Res<Time>,
	pm1: Option<NonSendMut<Pm1>>,
	mut buttons: Query<&mut ButtonEdges, With<Pm1PowerButton>>,
	mut chips: Query<(&mut PowerSources, &mut BatteryVoltage)>,
) -> Result {
	let Some(mut pm1) = pm1 else {
		return Ok(());
	};
	let now = time.elapsed();
	let pressed = pm1.power_button()?;
	if !pressed.is_empty() {
		for mut edges in buttons.iter_mut() {
			edges.0.extend(pressed.iter().copied());
		}
	}
	if pm1
		.last_status
		.is_some_and(|last| now.saturating_sub(last) < Pm1::STATUS_PERIOD)
	{
		return Ok(());
	}
	pm1.last_status = Some(now);
	let chip = pm1.chip;
	let (sources, voltage) = (pm1.power_sources()?, pm1.battery_voltage()?);
	let (mut current_sources, mut current_voltage) = chips.get_mut(chip)?;
	current_sources.set_if_neq(sources);
	current_voltage.set_if_neq(voltage);
	Ok(())
}

#[cfg(test)]
mod test {
	use super::*;

	/// A click wholly between two reads is still a press and its release, and
	/// a press already seen is not seen again.
	#[beet::test]
	fn a_click_between_reads_is_kept() {
		Pm1::button_edges(false, 0x80).xpect_eq(vec![true, false]);
		Pm1::button_edges(false, 0x81).xpect_eq(vec![true]);
		Pm1::button_edges(true, 0x01).xpect_eq(vec![]);
		Pm1::button_edges(true, 0x00).xpect_eq(vec![false]);
		Pm1::button_edges(true, 0x81).xpect_eq(vec![false, true]);
	}
}
