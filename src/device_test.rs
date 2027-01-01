//! On-device test entry for `cargo test -p beet_esp --lib`.
//!
//! Runs beet_esp's `#[beet::test]` unit tests on the ESP32-S3 through beet's own
//! harness (`beet::testing`), not a foreign one. The flow:
//!
//! 1. bring the chip up by hand (NOT `#[beet_esp::main]`, which force-links the
//!    firmware's `panic-rtt-target` handler — we install our own that exits);
//! 2. assemble a bevy `App` from the esp bring-up plugin plus
//!    [`TestPlugin`](beet::testing::TestPlugin), seeded with every test
//!    registered into the `linkme` slice via [`embedded_tests`];
//! 3. tick the schedule until the suite writes an `AppExit`, then report the
//!    result by exiting through semihosting — the probe-rs runner turns that exit
//!    code into the `cargo test` pass/fail.
//!
//! A failing assertion panics; the [`panic`] handler logs the message + location
//! over RTT (blocking until the host drains it) then exits non-zero, so the host
//! sees the failure. Only the first failure is reported (abort-on-first-failure):
//! there is no unwinding under `panic = abort`, so the runner cannot catch.

use crate::esp32_plugin::Esp32Plugin;
use crate::esp32_utils::async_bridge::spawn_driver;
use crate::esp32_utils::mem::Reserve;
use crate::esp32_utils::mem::init_esp;
use alloc::sync::Arc;
use beet::prelude::*;
use beet::testing::TestPlugin;
use beet::testing::TestRunnerConfig;
use beet::testing::embedded_tests;
use beet::testing::tests_bundle;
use core::fmt::Write;
use embassy_executor::Spawner;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::once_lock::OnceLock;
use embassy_sync::signal::Signal;
use embassy_time::Duration;
use embassy_time::Timer;
use esp_rtos::embassy::Executor;
use static_cell::StaticCell;

// every test is a task, and `action` is what gives the app somewhere to run one
#[cfg(not(feature = "action"))]
compile_error!("the on-device tests need the `action` feature to start");

// The esp-idf bootloader application descriptor, required to boot. Item-scope
// linker static, so it sits beside `main` rather than inside it.
crate::esp_app_desc!();

/// Internal SRAM reserve donated as a DMA-capable heap region. 64 KiB matches
/// the `#[beet_esp::main]` default, ample for the radio the `box_client` tests
/// run.
static mut RESERVE: Reserve<{ 64 * 1024 }> = Reserve::uninit();

/// Test-binary entry: bring up the chip, then run the beet test app.
#[esp_hal::main]
fn main() -> ! {
	// `esp_hal::init` + PSRAM/heap + RTT `log` + park peripherals, exactly as
	// `#[beet_esp::main]` does, but without its `panic-rtt-target` import.
	unsafe { init_esp(&raw mut RESERVE) };

	let mut app = App::new();
	// `Esp32Plugin` brings up embassy/clock/peripherals and sets the firmware
	// runner; override it with the test runner (last `set_runner` wins).
	app.add_plugins((Esp32Plugin, TestPlugin))
		.set_runner(esp_test_runner);
	// a second board on the proxy box's network (see `net::box_client`)
	#[cfg(feature = "box_client")]
	app.add_plugins(crate::net::box_client::BoxClientPlugin);
	app.world_mut()
		.spawn((TestRunnerConfig::default(), tests_bundle(embedded_tests())));
	app.run();
	unreachable!("the test runner reports via semihosting and never returns")
}

/// The executor the suite's app is ticked on, which only the server's tests ask
/// for.
#[cfg_attr(not(all(feature = "wifi", feature = "action")), allow(dead_code))]
struct TestSpawner(Spawner);

// SAFETY: the test binary runs on one core, its bevy runner and every test
// future polled inside the single embassy task that ticks the app, so the
// spawner is never touched from two threads.
unsafe impl Send for TestSpawner {}
unsafe impl Sync for TestSpawner {}

static SPAWNER: OnceLock<TestSpawner> = OnceLock::new();

/// Run `func`'s future on the embassy executor and await its output, for what
/// a test future can't drive itself, ie a socket or an embassy timer.
#[cfg_attr(not(all(feature = "wifi", feature = "action")), allow(dead_code))]
pub(crate) async fn on_embassy<T, Fut>(func: impl FnOnce(Spawner) -> Fut) -> T
where
	T: 'static + Send,
	Fut: 'static + Future<Output = T>,
{
	let spawner = SPAWNER.get().await.0;
	let done = Arc::new(Signal::<CriticalSectionRawMutex, T>::new());
	let sender = done.clone();
	let fut = func(spawner);
	spawn_driver(spawner, async move { sender.signal(fut.await) });
	done.wait().await
}

/// How long the schedule sleeps between ticks while async tests run.
const FRAME: Duration = Duration::from_millis(5);

/// Bevy runner for the test app: ticks the schedule on the embassy executor
/// until the suite writes an `AppExit`, then exits through semihosting so the
/// probe-rs runner reports the result. Mirrors `esp32_plugin::esp_runner`, but
/// watches for the suite outcome instead of looping forever.
fn esp_test_runner(mut app: App) -> AppExit {
	app.finish();
	app.cleanup();

	static EXECUTOR: StaticCell<Executor> = StaticCell::new();
	let executor = EXECUTOR.init(Executor::new());
	executor.run(move |spawner| {
		app.insert_non_send(spawner);
		SPAWNER.init(TestSpawner(spawner)).ok();
		spawn_driver(spawner, async move {
			loop {
				app.update();
				if let Some(exit) = app.should_exit() {
					// 0 = suite passed, non-zero = failed (a returned `Err`); a
					// panicking assertion never reaches here, it hits `panic`.
					semihosting::process::exit(exit.exit_code());
				}
				Timer::after(FRAME).await;
			}
		});
	})
}

/// Panic handler for the test binary: `panic-rtt-target`'s body, but ending in a
/// semihosting exit instead of `loop {}`.
///
/// Logs the `PanicInfo` (the matcher's Expected/Received message plus the
/// `#[track_caller]` location) over RTT in `BlockIfFull` mode, which blocks until
/// the host drains the buffer so the message is never lost, then exits non-zero
/// so the probe-rs runner reports failure. The firmware's `panic-rtt-target`
/// loops forever here, which would hang probe-rs.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
	critical_section::with(|_| {
		rtt_target::with_terminal_channel(|term| {
			term.set_mode(rtt_target::ChannelMode::BlockIfFull);
			let mut channel = term.write(0);
			let _ = writeln!(channel, "{info}");
		});
	});
	semihosting::process::exit(101)
}
