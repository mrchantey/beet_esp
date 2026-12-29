//! The controllers a [`SpiPixelDisplay`](super::SpiPixelDisplay) may have,
//! each brought up through mipidsi, and which of two alike a board carries.
use super::SpiPixelDisplayPins;
use beet::prelude::*;
use embedded_graphics_core::pixelcolor::Rgb565;
use embedded_hal::delay::DelayNs;
use esp_hal::delay::Delay;
use esp_hal::gpio::AnyPin;
use esp_hal::gpio::Flex;
use esp_hal::gpio::InputConfig;
use esp_hal::gpio::Level;
use mipidsi::dcs::InterfaceExt;
use mipidsi::dcs::SetAddressMode;
use mipidsi::interface::Interface;
use mipidsi::models::ILI9342CRgb565;
use mipidsi::models::Model;
use mipidsi::models::ModelInitError;
use mipidsi::models::ST7789;
use mipidsi::options::ModelOptions;

/// A display's controller, itself the [`Model`] mipidsi drives, so a display
/// is one type whichever it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Reflect)]
pub enum PixelDisplayModel {
	/// Sitronix ST7789, the M5StickS3's.
	St7789,
	/// Ilitek ILI9342C, an M5CoreS3's.
	Ili9342C,
	/// Ilitek ILI9342E, a newer M5CoreS3's: the C's geometry and drawing
	/// commands, its power and gamma set by registers of its own.
	Ili9342E,
}

impl PixelDisplayModel {
	/// The ILI9342E's extended commands enabled, then its power and gamma, as
	/// M5GFX sets them:
	/// <https://github.com/m5stack/M5GFX/blob/HEAD/src/lgfx/v1/panel/Panel_ILI9342.hpp>.
	const ILI9342E_SETUP: &'static [(u8, &'static [u8])] = &[
		(0xDD, &[0x01]),
		(0xD5, &[0x00]),
		(0xB1, &[0x22]),
		(0xC8, &[0x38]),
		(0xCB, &[0x1C]),
		(0xC9, &[0x1A]),
		(0xCA, &[0x1A]),
		(0xB7, &[0x5A, 0x41, 0x11, 0x19]),
		(0xE4, &[
			0x04, 0x08, 0x11, 0x06, 0x12, 0x07, 0x3A, 0x76, 0x47, 0x07, 0x0F,
			0x0A, 0x11, 0x19, 0x05,
		]),
		(0xE5, &[
			0x02, 0x03, 0x07, 0x06, 0x12, 0x07, 0x36, 0x5F, 0x48, 0x06, 0x10,
			0x0C, 0x16, 0x14, 0x09,
		]),
	];

	/// The ILI9342C's, likewise.
	const ILI9342C_SETUP: &'static [(u8, &'static [u8])] = &[
		(0xC8, &[0xFF, 0x93, 0x42]),
		(0xC0, &[0x12, 0x12]),
		(0xC1, &[0x03]),
		(0xC5, &[0xF2]),
		(0xB0, &[0xE0]),
		(0xF6, &[0x01, 0x00, 0x00]),
		(0xE0, &[
			0x00, 0x0C, 0x11, 0x04, 0x11, 0x08, 0x37, 0x89, 0x4C, 0x06, 0x0C,
			0x0A, 0x2E, 0x34, 0x0F,
		]),
		(0xE1, &[
			0x00, 0x0B, 0x11, 0x05, 0x13, 0x09, 0x33, 0x67, 0x48, 0x07, 0x0E,
			0x0B, 0x2E, 0x33, 0x0F,
		]),
		(0xB6, &[0x08, 0x82, 0x1D, 0x04]),
	];
}

impl Model for PixelDisplayModel {
	type ColorFormat = Rgb565;
	// the memory of each, whichever way up it is
	const FRAMEBUFFER_SIZE: (u16, u16) = (320, 320);

	fn init<DELAY: DelayNs, DI: Interface>(
		&mut self,
		interface: &mut DI,
		delay: &mut DELAY,
		options: &ModelOptions,
	) -> Result<SetAddressMode, ModelInitError<DI::Error>> {
		let setup = match self {
			Self::St7789 => return ST7789.init(interface, delay, options),
			Self::Ili9342C => Self::ILI9342C_SETUP,
			Self::Ili9342E => Self::ILI9342E_SETUP,
		};
		// what either takes after a reset, before it answers a command
		delay.delay_ms(5);
		for (command, params) in setup {
			interface.write_raw(*command, params)?;
		}
		ILI9342CRgb565.init(interface, delay, options)
	}
}

/// The wires of a display before its bus is up, driven by hand: the data pin
/// is read back on, which the SPI driver wires one way.
pub struct ControllerProbe<'a> {
	sck: Flex<'a>,
	data: Flex<'a>,
	cs: Flex<'a>,
	dc: Flex<'a>,
}

impl<'a> ControllerProbe<'a> {
	/// The probe of a display on `pins`, claimed by the caller.
	pub fn new(
		sck: AnyPin<'a>,
		data: AnyPin<'a>,
		cs: AnyPin<'a>,
		dc: AnyPin<'a>,
	) -> Self {
		let output = |pin: AnyPin<'a>, level: Level| {
			let mut pin = Flex::new(pin);
			pin.set_level(level);
			pin.set_output_enable(true);
			pin
		};
		Self {
			sck: output(sck, Level::Low),
			data: output(data, Level::Low),
			cs: output(cs, Level::High),
			dc: output(dc, Level::Low),
		}
	}

	/// Which ILI9342 this is, from two registers only the E has and keeps:
	/// the C answers neither with what was written. M5GFX asks the same.
	pub fn ili9342(&mut self) -> PixelDisplayModel {
		self.write(0xD9, 0x00);
		self.write(0xDD, 0x01);
		self.write(0xCB, 0x1C);
		let kept = (self.parameter(0xDD), self.parameter(0xCB));
		self.write(0xD9, 0x00);
		match kept {
			(0x01, 0x1C) => PixelDisplayModel::Ili9342E,
			_ => PixelDisplayModel::Ili9342C,
		}
	}

	/// The first parameter of `command`, the seven bits that arrive whole.
	fn parameter(&mut self, command: u8) -> u8 {
		self.write(0xD9, 0x11);
		self.cs.set_level(Level::Low);
		self.send(command, Level::Low);
		self.dc.set_level(Level::High);
		self.data.set_output_enable(false);
		self.data.apply_input_config(&InputConfig::default());
		self.data.set_input_enable(true);
		self.clock();
		let mut value = 0u8;
		for _ in 0..8 {
			Self::pause();
			value = value << 1 | self.data.is_high() as u8;
			self.sck.set_level(Level::High);
			Self::pause();
			self.sck.set_level(Level::Low);
		}
		self.cs.set_level(Level::High);
		self.data.set_level(Level::Low);
		self.data.set_output_enable(true);
		self.send(0x00, Level::Low);
		value >> 1
	}

	fn write(&mut self, command: u8, param: u8) {
		self.cs.set_level(Level::Low);
		self.send(command, Level::Low);
		self.send(param, Level::High);
		self.send(0x00, Level::Low);
		self.cs.set_level(Level::High);
	}

	/// Clocks `byte` out, high bit first, `dc` low for a command.
	fn send(&mut self, byte: u8, dc: Level) {
		self.dc.set_level(dc);
		for bit in (0..8).rev() {
			self.data.set_level((byte >> bit & 1 == 1).into());
			self.clock();
		}
	}

	fn clock(&mut self) {
		Self::pause();
		self.sck.set_level(Level::High);
		Self::pause();
		self.sck.set_level(Level::Low);
		Self::pause();
	}

	fn pause() { Delay::new().delay_micros(1); }
}

/// Which ILI9342 is on `pins`, asked before its display claims them.
pub fn identify_ili9342(
	pins: SpiPixelDisplayPins,
) -> Result<PixelDisplayModel> {
	use crate::board::Hardware;
	Hardware::lend_pins(
		[pins.sck, pins.mosi, pins.cs, pins.dc],
		|[sck, data, cs, dc]| ControllerProbe::new(sck, data, cs, dc).ili9342(),
	)
}
