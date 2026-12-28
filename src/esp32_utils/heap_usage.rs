//! What the heap holds, counted as each allocation is made and freed.
//!
//! [`esp_alloc`]'s own statistics walk every block of the heap for each
//! allocation and each free, every step a read of PSRAM, so a world of any size
//! slows until it stands still. This counts through its hooks instead, which
//! costs the same however much is held.

use core::ops::Range;
use core::sync::atomic::AtomicUsize;
use core::sync::atomic::Ordering::Relaxed;
use esp_alloc::EspHeap;
use esp_alloc::MemoryCapability;
use esp_alloc::export::enumset::EnumSet;

/// Where the ESP32-S3 maps PSRAM for data, everything else being its own SRAM.
const PSRAM_ADDRESSES: Range<usize> = 0x3C00_0000..0x3E00_0000;

static INTERNAL: HeapCounter = HeapCounter::new();
static EXTERNAL: HeapCounter = HeapCounter::new();

/// What one kind of memory's heap holds, in bytes asked for: the allocator's own
/// headers and rounding are not in it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HeapUsage {
	/// Bytes the heap was given.
	pub size: usize,
	/// Bytes held now.
	pub used: usize,
	/// The most bytes ever held at once.
	pub peak: usize,
}

impl HeapUsage {
	/// The chip's own SRAM, which the radio needs.
	pub fn internal() -> Self { INTERNAL.usage() }

	/// The PSRAM, where the world lives.
	pub fn external() -> Self { EXTERNAL.usage() }

	/// Counts a region of `size` bytes at `start` as given to the heap.
	pub(crate) fn add_region(start: usize, size: usize) {
		HeapCounter::of(start).size.fetch_add(size, Relaxed);
	}
}

struct HeapCounter {
	size: AtomicUsize,
	used: AtomicUsize,
	peak: AtomicUsize,
}

impl HeapCounter {
	const fn new() -> Self {
		Self {
			size: AtomicUsize::new(0),
			used: AtomicUsize::new(0),
			peak: AtomicUsize::new(0),
		}
	}

	fn of(address: usize) -> &'static Self {
		if PSRAM_ADDRESSES.contains(&address) {
			&EXTERNAL
		} else {
			&INTERNAL
		}
	}

	fn usage(&self) -> HeapUsage {
		HeapUsage {
			size: self.size.load(Relaxed),
			used: self.used.load(Relaxed),
			peak: self.peak.load(Relaxed),
		}
	}
}

/// Called by [`esp_alloc`] after each allocation, `address` 0 where it failed.
#[unsafe(no_mangle)]
fn _esp_alloc_alloc(
	_heap: &EspHeap,
	_capabilities: EnumSet<MemoryCapability>,
	address: usize,
	size: usize,
) {
	if address != 0 {
		let counter = HeapCounter::of(address);
		let used = counter.used.fetch_add(size, Relaxed) + size;
		counter.peak.fetch_max(used, Relaxed);
	}
}

/// Called by [`esp_alloc`] before each free.
#[unsafe(no_mangle)]
fn _esp_alloc_dealloc(_heap: &EspHeap, address: usize, size: usize) {
	if address != 0 {
		HeapCounter::of(address).used.fetch_sub(size, Relaxed);
	}
}
