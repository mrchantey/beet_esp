//! The M5CoreS3's power: the AXP2101 power chip and the AW9523B expander,
//! which between them hold the rails, resets and backlight no GPIO reaches.
//!
//! Registers and values are M5GFX's own,
//! <https://github.com/m5stack/M5GFX/blob/HEAD/src/board_detect/m5/pmic_ops.hpp>.
use crate::board::*;
use crate::surface::*;
use beet::prelude::*;
use esp_hal::delay::Delay;

/// The M5CoreS3's power on its [`I2cBus`], a child of it naming the display it
/// powers: [`power_up`] raises the rails and resets the display and touch
/// controllers, and [`light_backlights`] lights the display once it is up.
///
/// The board's 5 V output stays off: enabling it into an empty rail can dip the
/// supply until the AXP2101 powers the board off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct CoreS3Power {
	/// The entity of the [`SpiPixelDisplay`] it powers.
	pub display: Entity,
}

impl CoreS3Power {
	/// The AXP2101's address, and its chip id's register and value.
	const AXP2101: (u8, u8, u8) = (0x34, 0x03, 0x4A);
	/// The AW9523B's, likewise.
	const AW9523: (u8, u8, u8) = (0x58, 0x10, 0x23);
	/// The AXP2101's LDO switches, bit 7 the backlight's DLDO1.
	const LDO_ENABLE: u8 = 0x90;
	/// DLDO1's voltage, 0.5 V and a tenth each step.
	const BACKLIGHT_VOLTAGE: u8 = 0x99;
	/// The AW9523B's second port, its bit 1 the display's reset.
	const PORT1: u8 = 0x03;
	const DISPLAY_RESET: u8 = 1 << 1;

	/// Raises every rail but the backlight's and takes the touch controller
	/// out of reset.
	fn raise_rails(bus: I2cDriver) -> Result {
		let (address, register, id) = Self::AXP2101;
		let axp2101 = bus.chip(address);
		axp2101.expect_id(register, id)?;
		// a dip on a converter reports, never powers the board off
		axp2101.update8(0x23, |value| value & !0x1F)?;
		let (address, register, id) = Self::AW9523;
		let aw9523 = bus.chip(address);
		aw9523.expect_id(register, id)?;
		// levels first, then which pins are outputs, push-pull and GPIO
		aw9523.update8(0x02, |value| value | 0x05)?;
		aw9523.update8(Self::PORT1, |value| value | 0x03)?;
		for (register, value) in [
			(0x04, 0x18),
			(0x05, 0x0C),
			(0x11, 0x10),
			(0x12, 0xFF),
			(0x13, 0xFF),
		] {
			aw9523.write8(register, value)?;
		}
		let axp2101 = bus.chip(Self::AXP2101.0);
		// the backlight's rail stays down until the display holds a frame
		axp2101.write8(Self::LDO_ENABLE, 0x3F)?;
		// the camera's and SD card's rails, 3.3 V
		axp2101.write8(0x94, 28)?;
		axp2101.write8(0x95, 28)
	}

	/// Pulses the display controller's reset.
	fn reset_display(bus: I2cDriver) -> Result {
		let aw9523 = bus.chip(Self::AW9523.0);
		aw9523.update8(Self::PORT1, |value| value & !Self::DISPLAY_RESET)?;
		Delay::new().delay_millis(10);
		aw9523.update8(Self::PORT1, |value| value | Self::DISPLAY_RESET)?;
		// it answers no command for 120 ms after a reset
		Delay::new().delay_millis(120);
		OK
	}

	/// Lights the backlight, whole.
	fn light(bus: I2cDriver) -> Result {
		let axp2101 = bus.chip(Self::AXP2101.0);
		axp2101.write8(Self::BACKLIGHT_VOLTAGE, 28)?;
		axp2101.update8(Self::LDO_ENABLE, |value| value | 0x80)
	}

	/// Whether the backlight's rail is up.
	#[cfg(test)]
	pub fn is_lit(bus: I2cDriver) -> Result<bool> {
		let axp2101 = bus.chip(Self::AXP2101.0);
		(axp2101.read8(Self::LDO_ENABLE)? & 0x80 != 0).xok()
	}
}

/// Powers each [`CoreS3Power`] added, then asks its display which controller
/// it has, since boards ship with either ILI9342.
pub fn power_up(
	added: Query<(&ChildOf, &CoreS3Power), Added<CoreS3Power>>,
	buses: Query<&I2cDriver>,
	mut displays: Query<&mut SpiPixelDisplay>,
) -> Result {
	for (bus, power) in added.iter() {
		CoreS3Power::raise_rails(*buses.get(bus.parent())?)?;
		CoreS3Power::reset_display(*buses.get(bus.parent())?)?;
		let mut display = displays.get_mut(power.display)?;
		display.model = identify_ili9342(display.pins)?;
	}
	OK
}

/// Lights the backlight of each [`CoreS3Power`] added, its display cleared.
pub fn light_backlights(
	added: Query<&ChildOf, Added<CoreS3Power>>,
	buses: Query<&I2cDriver>,
) -> Result {
	for bus in added.iter() {
		CoreS3Power::light(*buses.get(bus.parent())?)?;
	}
	OK
}
