//! ESP32 runtime plumbing shared across subsystems: heap/PSRAM bring-up
//! ([`mem`]), what the heap holds ([`heap_usage`]), boot/health telemetry
//! ([`health`]), the board's secrets ([`flash_secrets`]), the sync↔async
//! [`async_bridge`] (and its [`async_utils`] spawner), and the SNTP wall
//! [`clock`]. The hardware-agnostic [`esp32_plugin`](crate::esp32_plugin) wires
//! these together.

pub mod async_bridge;
#[cfg(feature = "device")]
pub mod flash_secrets;
pub mod frame_pace;
#[cfg(feature = "device")]
pub mod health;
#[cfg(feature = "device")]
pub mod heap_usage;
#[cfg(feature = "device")]
pub mod mem;

// only a device runs frames, and the host tests when they are due
#[cfg(any(test, feature = "device"))]
pub mod pacer;

#[cfg(all(feature = "device", feature = "action"))]
pub mod async_utils;
#[cfg(feature = "clock")]
pub mod clock;

pub mod prelude {
	// Re-export the module, not its contents, so callers reach the primitives via
	// the `async_bridge::` prefix (e.g. `async_bridge::spawn_worker`).
	pub use super::async_bridge;
	#[cfg(feature = "device")]
	pub use super::flash_secrets::*;
	pub use super::frame_pace::FramePace;
	pub use super::frame_pace::wake_runner;
	#[cfg(feature = "device")]
	pub use super::health::*;
	#[cfg(feature = "device")]
	pub use super::heap_usage::*;
	#[cfg(feature = "device")]
	pub use super::mem::External;
	#[cfg(feature = "device")]
	pub use super::mem::Internal;
	#[cfg(feature = "device")]
	pub use super::mem::PsramInfo;
	#[cfg(feature = "device")]
	pub use super::mem::init_rtt_log;

	#[cfg(all(feature = "device", feature = "action"))]
	pub use super::async_utils::*;
	#[cfg(feature = "clock")]
	pub use super::clock::*;
}
