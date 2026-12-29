//! Espressif's ESP32-S3 DevKit, declared.
use esp_hal::psram::FlashFreq;
use esp_hal::psram::PsramConfig;
use esp_hal::psram::PsramMode;
use esp_hal::psram::PsramSize;
use esp_hal::psram::SpiRamFreq;

/// Espressif's ESP32-S3 DevKit: 16 MB of flash and an addressable LED on
/// GPIO48. The Alvik's Arduino Nano ESP32 shares its flash layout.
pub struct Esp32S3DevKit;

impl Esp32S3DevKit {
	/// The flash, in bytes.
	pub const FLASH: usize = 16 * 1024 * 1024;
	/// The flash layout, its secrets in the last 64 KiB.
	pub const PARTITIONS: &'static [u8] =
		include_bytes!("../../boards/esp32-s3-devkit/partitions.csv");
	/// The pins the chip keeps for itself: 19 and 20 its USB-Serial-JTAG, the
	/// probe's link, and 26 to 37 the flash and octal PSRAM.
	pub const RESERVED_PINS: &'static [u8] =
		&[19, 20, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37];
	/// Its PSRAM, its wiring asked of the chip, since DevKits ship with
	/// either, and at the 40 MHz any of them holds.
	pub const PSRAM: PsramConfig = PsramConfig {
		mode: PsramMode::Auto,
		size: PsramSize::AutoDetect,
		core_clock: None,
		flash_frequency: FlashFreq::FlashFreq80m,
		ram_frequency: SpiRamFreq::Freq40m,
	};
	/// The on-board WS2812 LED's pin.
	pub const LED: Option<u8> = Some(48);
}
