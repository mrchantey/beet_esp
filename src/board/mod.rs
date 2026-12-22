//! A board: the chip's pins and buses wired to what it carries, declared by
//! the numbers it names and claimed from [`Hardware`] by each part's driver.
//! Its flash layout is `boards/<board>/partitions.csv`, which a firmware built
//! for it carries for the host to flash with, see [`TargetBoard`].
mod esp32_s3_devkit;
pub use esp32_s3_devkit::*;
mod hardware;
pub use hardware::*;
#[cfg(feature = "m5_stick_s3")]
mod m5_stick_s3;
#[cfg(feature = "m5_stick_s3")]
pub use m5_stick_s3::*;

/// The board this firmware is built for, named by its feature: the
/// M5StickS3 under `m5_stick_s3`, else the ESP32-S3 DevKit.
///
/// [`esp_app_desc!`](crate::esp_app_desc) writes its `PARTITIONS` into the
/// image's `.beet_esp.partitions` section, which `scripts/partition-table.sh`
/// reads back, so a firmware is always flashed with its own board's layout.
pub type TargetBoard = Selected;

#[cfg(feature = "m5_stick_s3")]
type Selected = M5StickS3;
#[cfg(not(feature = "m5_stick_s3"))]
type Selected = Esp32S3DevKit;
