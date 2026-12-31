//! The M5PM1, the power chip of the M5StickS3: its rails, battery and
//! power button, over I2C.
//!
//! Registers are from M5Stack's own driver header,
//! <https://github.com/m5stack/M5PM1/blob/HEAD/src/M5PM1.h>.
use crate::board::I2cBuses;
use crate::board::I2cChip;
use crate::surface::ButtonEdges;
use alloc::vec;
use alloc::vec::Vec;
use beet::prelude::*;
use core::time::Duration;

/// An M5PM1, a child of its [`I2cBus`](crate::board::I2cBus):
/// [`drive_power_chips`] brings it up, raising the display's rail and taking
/// the power button as input, then keeps its components current.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
#[require(Pm1, PowerSources, BatteryVoltage)]
pub struct M5Pm1 {
	/// The chip's GPIO powering the display, raised at bring up.
	pub display_rail: Option<u8>,
}

/// The power button of the [`M5Pm1`] it is a child of, a
/// [`SurfaceButton`](crate::surface::SurfaceButton)'s driver. Its state is read
/// from the chip's `BTN_STATUS`, which remembers one press until it is read, so
/// a click inside a long frame is still a click, two of them one. Its clicks
/// are patterns of those edges: the chip's own click events never arrive
/// without an IRQ pin, which the M5StickS3 wires none of.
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

/// The driver of an [`M5Pm1`], on its entity, empty until the chip is up.
#[derive(Default, Component)]
pub struct Pm1(Option<Pm1Driver>);

/// An M5PM1 brought up.
pub struct Pm1Driver {
	chip: I2cChip,
	/// Whether the power button was down when last read.
	button_down: bool,
	/// When the slow readings were last taken.
	last_status: Option<Duration>,
}

impl Pm1Driver {
	/// Brings `chip` up: wakes it, raises the `display_rail` and takes the power
	/// button as input.
	fn new(chip: I2cChip, display_rail: Option<u8>) -> Result<Self> {
		let pm1 = Self {
			chip,
			button_down: false,
			last_status: None,
		};
		let id = chip.read8(Self::DEVICE_ID)?;
		info!("pm1: device id {id:#04x}");
		chip.write8(Self::I2C_CFG, 0x00)?;
		if let Some(pin) = display_rail {
			pm1.raise_rail(pin)?;
		}
		pm1.power_button_as_input()?;
		pm1.xok()
	}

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

	/// Raises the chip's GPIO `pin` as a push-pull output held high, as
	/// M5GFX powers the M5StickS3's display.
	pub fn raise_rail(&self, pin: u8) -> Result {
		self.chip
			.update8(Self::GPIO_FUNC0, |value| value & !(0b11 << (pin * 2)))?;
		self.chip
			.update8(Self::GPIO_MODE, |value| value | 1 << pin)?;
		self.chip
			.update8(Self::GPIO_DRV, |value| value & !(1 << pin))?;
		self.chip.update8(Self::GPIO_OUT, |value| value | 1 << pin)
	}

	/// Turns the power button's click reboot and double click shutdown off,
	/// so its presses reach the firmware. Written every boot, since the chip
	/// keeps the registers across an ESP32 reset and nothing else may be
	/// assumed of them.
	pub fn power_button_as_input(&self) -> Result {
		self.chip
			.update8(Self::BTN_CFG_1, |value| value & 0b0111_1111 | 1)?;
		self.chip.update8(Self::BTN_CFG_2, |value| value | 1)
	}

	/// The power button's presses and releases since the last read.
	pub fn power_button(&mut self) -> Result<Vec<bool>> {
		let status = self.chip.read8(Self::BTN_STATUS)?;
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
	pub fn power_sources(&self) -> Result<PowerSources> {
		let bits = self.chip.read8(Self::PWR_SRC)?;
		Ok(PowerSources {
			usb: bits & 0b001 != 0,
			port: bits & 0b010 != 0,
			battery: bits & 0b100 != 0,
		})
	}

	/// The battery's voltage.
	pub fn battery_voltage(&self) -> Result<BatteryVoltage> {
		let low = self.chip.read8(Self::VBAT_L)?;
		let high = self.chip.read8(Self::VBAT_L + 1)?;
		Ok(BatteryVoltage {
			millivolts: u16::from_le_bytes([low, high]),
		})
	}

	/// Reboots the stick, as a click of its power button does by default.
	pub fn reboot(&self) -> Result { self.chip.write8(Self::SYS_CMD, 0xA2) }

	/// Reboots the ESP32 into its ROM download mode, which holds the
	/// boot pin low until the power button is clicked. A click then reboots
	/// nothing where [`Self::BTN_CFG_1`] says so, and a probe's reset never
	/// reads the pin again, so what starts the firmware is a watchdog reset:
	/// `espflash board-info --after watchdog-reset`.
	pub fn download_mode(&self) -> Result {
		self.chip.write8(Self::SYS_CMD, 0xA3)
	}
}

/// Brings up each [`M5Pm1`] added, then reads its power button each
/// frame, and its rails and battery every [`Pm1Driver::STATUS_PERIOD`], into its
/// components. One system, since each costs a board some 4 KB of flash.
pub fn drive_power_chips(
	time: Res<Time>,
	mut chips: Query<(
		Ref<M5Pm1>,
		&ChildOf,
		&mut Pm1,
		&mut PowerSources,
		&mut BatteryVoltage,
		Option<&Children>,
	)>,
	mut buses: I2cBuses,
	mut buttons: Query<&mut ButtonEdges, With<Pm1PowerButton>>,
) -> Result {
	let now = time.elapsed();
	for (declared, bus, mut pm1, mut sources, mut voltage, children) in
		chips.iter_mut()
	{
		// once, so a chip that will not come up holds no later frame
		if declared.is_added() {
			let chip =
				buses.driver(bus)?.chip(Pm1Driver::ADDRESS).that_sleeps();
			pm1.0 = Some(Pm1Driver::new(chip, declared.display_rail)?);
		}
		let Some(pm1) = &mut pm1.0 else {
			continue;
		};
		let pressed = pm1.power_button()?;
		if !pressed.is_empty() {
			for child in children.into_iter().flatten() {
				if let Ok(mut edges) = buttons.get_mut(*child) {
					edges.0.extend(pressed.iter().copied());
				}
			}
		}
		if pm1.last_status.is_some_and(|last| {
			now.saturating_sub(last) < Pm1Driver::STATUS_PERIOD
		}) {
			continue;
		}
		pm1.last_status = Some(now);
		sources.set_if_neq(pm1.power_sources()?);
		voltage.set_if_neq(pm1.battery_voltage()?);
	}
	OK
}

#[cfg(test)]
mod test {
	use super::*;

	/// A click wholly between two reads is still a press and its release, and
	/// a press already seen is not seen again.
	#[beet::test]
	fn a_click_between_reads_is_kept() {
		Pm1Driver::button_edges(false, 0x80).xpect_eq(vec![true, false]);
		Pm1Driver::button_edges(false, 0x81).xpect_eq(vec![true]);
		Pm1Driver::button_edges(true, 0x01).xpect_eq(vec![]);
		Pm1Driver::button_edges(true, 0x00).xpect_eq(vec![false]);
		Pm1Driver::button_edges(true, 0x81).xpect_eq(vec![false, true]);
	}
}
