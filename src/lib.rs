#![no_std]
// The lib doubles as the on-device test target (`[lib] harness = false`): under
// `cargo test` it is a `no_main` binary whose entry is `device_test::main`, not
// libtest's. A normal `cargo build` is unaffected (no `test` cfg).
#![cfg_attr(all(test, feature = "device"), no_main)]

extern crate alloc;
#[cfg(all(test, not(feature = "device")))]
extern crate std;

// Re-exported so the macros below (and `#[beet_esp::main]`) can reach these
// crates hermetically via absolute paths, without the calling example having to
// import ESP internals itself. Gated on `device`: without the hardware stack the
// crate compiles for the host (the scene-definition types only).
#[cfg(feature = "device")]
pub use esp_alloc;
#[cfg(feature = "device")]
pub use esp_bootloader_esp_idf;
#[cfg(feature = "device")]
pub use esp_hal;
#[cfg(feature = "device")]
pub use rtt_target;

/// Firmware panic handler: log the panic over RTT (in `BlockIfFull` so the
/// message is never lost), then halt. This is `panic-rtt-target`'s behaviour
/// inlined, so the crate owns its single `#[panic_handler]` rather than
/// force-linking an external one — which is what lets the on-device test build
/// swap in its own semihosting-exit handler (see `device_test`) without two
/// handlers colliding.
///
/// `not(test)` so the lib-as-test target (`cargo test`) uses its handler instead.
#[cfg(all(feature = "device", not(test)))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
	use core::fmt::Write;
	critical_section::with(|_| {
		rtt_target::with_terminal_channel(|term| {
			term.set_mode(rtt_target::ChannelMode::BlockIfFull);
			let mut channel = term.write(0);
			let _ = writeln!(channel, "{info}");
		});
		loop {
			core::sync::atomic::compiler_fence(
				core::sync::atomic::Ordering::SeqCst,
			);
		}
	})
}

// a host's tests run through beet's own harness, a board's through `device_test`
#[cfg(all(test, not(feature = "device")))]
beet::test_main!();

/// `#[beet_esp::main]` — wraps `fn main` with the ESP32 entry boilerplate.
#[cfg(feature = "device")]
pub use beet_esp_macros::main;

#[cfg(feature = "alvik")]
pub mod alvik;
// A board's declaration and the pins and buses its parts claim.
#[cfg(feature = "device")]
pub mod board;
// The on-device test entry: chip bring-up + beet test runner + semihosting exit
// + the test panic handler. Test-only, so a normal firmware build never links
// its `#[panic_handler]` (which would collide with the firmware's).
#[cfg(all(test, feature = "device"))]
mod device_test;
#[cfg(feature = "device")]
pub mod esp32_plugin;
// Blobs on the board's own flash, the engine compiled for a host's tests too.
#[cfg(feature = "flash_store")]
pub mod flash_store;
// ESP32 runtime plumbing: heap/PSRAM, health, the async bridge, the SNTP clock.
// The bridge's pipes alone compile for the host, for the flash store's tests.
#[cfg(any(feature = "device", feature = "flash_store"))]
pub mod esp32_utils;
// Scene-carried control scripting (the QuickJS backend).
pub mod scripting;
// Cross-cutting utilities: the WS2812 LED and the RNG backend.
pub mod utils;
// The page a board's display shows, a surface's half that needs no chip.
#[cfg(feature = "pixel")]
pub mod page;
// A board's display and buttons as a beet pixel surface and its controls.
#[cfg(all(feature = "device", feature = "pixel"))]
pub mod surface;
// ESP-specific scene wiring on top of the upstream scene server (which loads the
// device's real routes over the wire).
#[cfg(feature = "wifi")]
pub mod net;
#[cfg(feature = "scene_server")]
pub mod scene;
// One-off capabilities a pushed scene composes, ie the visit counter or the
// perceive-act body.
#[cfg(feature = "action")]
pub mod extra;
// The firmware runtime a binary pairs with its baked entry.
#[cfg(any(feature = "device", feature = "stand_in"))]
pub mod runtime;

pub mod prelude {
	#[cfg(feature = "alvik")]
	pub use crate::alvik::prelude::*;
	#[cfg(feature = "device")]
	pub use crate::board::*;
	#[cfg(feature = "device")]
	pub use crate::esp_app_desc;
	#[cfg(feature = "device")]
	pub use crate::esp32_plugin::*;
	#[cfg(any(feature = "device", feature = "flash_store"))]
	pub use crate::esp32_utils::prelude::*;
	#[cfg(feature = "action")]
	pub use crate::extra::prelude::*;
	#[cfg(feature = "flash_store")]
	pub use crate::flash_store::prelude::*;
	#[cfg(feature = "device")]
	pub use crate::main;
	#[cfg(any(feature = "device", feature = "stand_in"))]
	pub use crate::runtime::*;
	#[cfg(feature = "scene_server")]
	pub use crate::scene::prelude::*;
	// Empty unless the scripting layer is enabled; gate to avoid an unused glob.
	#[cfg(feature = "scripting")]
	pub use crate::scripting::prelude::*;
	// Empty unless the LED is enabled; gate to avoid an unused glob.
	#[cfg(feature = "wifi")]
	pub use crate::net::*;
	#[cfg(feature = "pixel")]
	pub use crate::page::*;
	#[cfg(all(feature = "device", feature = "pixel"))]
	pub use crate::surface::*;
	#[cfg(feature = "led")]
	pub use crate::utils::prelude::*;
}

/// Emit the esp-idf bootloader application descriptor required to boot, and
/// the flash layout of the [`TargetBoard`](crate::board::TargetBoard) the
/// host flashes the image with, in its `.beet_esp.partitions` section.
///
/// Invoke once at module scope (each is a linker-section static, so it can't
/// live inside `main`). Hides the `esp_bootloader_esp_idf::esp_app_desc!()`
/// plumbing from examples. Device-only.
#[cfg(feature = "device")]
#[macro_export]
macro_rules! esp_app_desc {
	() => {
		$crate::esp_bootloader_esp_idf::esp_app_desc!();
		#[used]
		#[unsafe(link_section = ".beet_esp.partitions")]
		static __BEET_ESP_PARTITIONS: [u8;
			$crate::board::TargetBoard::PARTITIONS.len()] = {
			let table = $crate::board::TargetBoard::PARTITIONS;
			let mut bytes = [0; $crate::board::TargetBoard::PARTITIONS.len()];
			let mut index = 0;
			while index < table.len() {
				bytes[index] = table[index];
				index += 1;
			}
			bytes
		};
	};
}

/// Bytes of internal SRAM reclaimed from the second-stage bootloader, otherwise
/// unused. Donated as an [`Internal`](crate::esp32_utils::mem::Internal) heap region so the
/// Wi-Fi/BLE radio's DMA allocations have somewhere to go.
#[cfg(feature = "device")]
pub const RECLAIMED_INTERNAL_BYTES: usize = 73744;
