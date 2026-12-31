//! The firmware with no chip beneath it: [`BeetRuntimePlugin`] and the entry
//! `beet_esp` bakes in, linked for a Cortex-M by stock Rust. Nothing runs it.
//! It is what the firmware holds of Beet, so `just size` weighs it to see that
//! grow on a machine without the esp toolchain.
#![no_std]
#![no_main]

use beet::prelude::*;
use beet_esp::prelude::*;
use core::alloc::GlobalAlloc;
use core::alloc::Layout;
use core::panic::PanicInfo;
use core::sync::atomic::AtomicUsize;
use core::sync::atomic::Ordering;

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
	let mut app = App::new();
	app.add_plugins((
		BeetRuntimePlugin,
		BakedEntry::bsx(include_str!("../../firmware.bsx")),
	));
	app.world_mut().spawn(crate_registration!());
	app.run();
	halt()
}

/// An address the compiler cannot foresee, so nothing after an allocation is
/// found unreachable and left out.
struct Heap(AtomicUsize);

#[global_allocator]
static HEAP: Heap = Heap(AtomicUsize::new(0));

unsafe impl GlobalAlloc for Heap {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		self.0.fetch_add(layout.size(), Ordering::Relaxed) as *mut u8
	}
	unsafe fn dealloc(&self, _pointer: *mut u8, _layout: Layout) {}
}

struct OneThread;
critical_section::set_impl!(OneThread);
unsafe impl critical_section::Impl for OneThread {
	unsafe fn acquire() -> critical_section::RawRestoreState { false }
	unsafe fn release(_state: critical_section::RawRestoreState) {}
}

#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
	_dest: *mut u8,
	_len: usize,
) -> Result<(), getrandom::Error> {
	Ok(())
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
	error!("{info}");
	halt()
}

fn halt() -> ! {
	loop {
		core::hint::spin_loop();
	}
}
