//! Blobs on the board's own flash, in the `store` partition of its layout
//! ([`TargetBoard`](crate::board::TargetBoard)'s `PARTITIONS`).
//!
//! [`FlashStore`] is beet's [`BlobStore`](beet::prelude::BlobStore) over it, each
//! call answered by one worker that owns the flash.
//!
//! [`FlashBlobs`] is the engine: littlefs over any NOR flash, with no Bevy and
//! no Embassy in it, so its suite runs on a host over a simulated flash that
//! loses power at every write and erase (`just test-host`).
mod engine;
mod error;
mod flash_store;
// a host compiles the worker, and its tests alone run it
#[cfg_attr(not(any(feature = "device", test)), expect(dead_code))]
mod flash_worker;
mod partition;
pub use engine::*;
pub use error::*;
pub use flash_store::*;
#[cfg(feature = "device")]
pub(crate) use flash_worker::spawn_flash_store;
pub use partition::*;
// what littlefs's C calls and nothing else on the chip defines
#[cfg(target_arch = "xtensa")]
mod libc_stubs;
#[cfg(all(test, not(feature = "device")))]
mod sim;

pub mod prelude {
	pub use super::engine::*;
	pub use super::error::*;
	pub use super::flash_store::*;
	pub use super::partition::*;
}
