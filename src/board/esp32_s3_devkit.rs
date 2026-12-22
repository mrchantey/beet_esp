//! Espressif's ESP32-S3 DevKit, declared.

/// Espressif's ESP32-S3 DevKit: 16 MB of flash and an addressable LED on
/// GPIO48. The Alvik's Arduino Nano ESP32 shares its flash layout.
pub struct Esp32S3DevKit;

impl Esp32S3DevKit {
	/// The flash, in bytes.
	pub const FLASH: usize = 16 * 1024 * 1024;
	/// The flash layout, its secrets in the last 64 KiB.
	pub const PARTITIONS: &'static [u8] =
		include_bytes!("../../boards/esp32-s3-devkit/partitions.csv");
	/// The on-board WS2812 LED's pin.
	pub const LED: Option<u8> = Some(48);
}
