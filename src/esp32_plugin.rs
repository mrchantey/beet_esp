//! ESP32/Bevy bring-up: the embassy/`esp-rtos` starter and the baseline app
//! plugin. [`Esp32Plugin`] initialises the chip and embassy in a `PreStartup`
//! system, keeps the peripherals the runtime needs, and installs a runner so a
//! bare-metal app is driven by plain [`App::run`]. A board's pins and buses
//! are claimed from [`Hardware`](crate::board::Hardware).

use crate::esp32_utils::async_bridge::spawn_driver;
use crate::esp32_utils::frame_pace;
use crate::esp32_utils::frame_pace::FramePace;
#[cfg(feature = "action")]
use crate::esp32_utils::frame_pace::wake_runner;
use alloc::sync::Arc;
use beet::prelude::*;
use core::cell::RefCell;
use embassy_futures::select::Either;
use embassy_futures::select::select;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::Duration;
use embassy_time::Timer;
use esp_hal::peripherals::Peripherals;
use esp_hal::timer::timg::TimerGroup;
use esp_rtos::embassy::Executor;
use static_cell::StaticCell;

/// Hand-off slot for the chip peripherals.
///
/// `esp_hal::init()` may only run once, and it has to run in `main` (inside
/// [`mem::init_esp`](crate::esp32_utils::mem::init_esp), via
/// [`#[beet_esp::main]`](crate::main)) so PSRAM is mapped and registered
/// *before* `App::new()` builds the `World` and its type registry. The resulting
/// [`Peripherals`] are parked here for [`bring_up`] (a `PreStartup` system) to
/// collect, instead of `bring_up` calling `esp_hal::init()` a second time.
static PERIPHERALS: critical_section::Mutex<
	core::cell::Cell<Option<Peripherals>>,
> = critical_section::Mutex::new(core::cell::Cell::new(None));

/// Park the chip peripherals for [`bring_up`] to collect. Called once from
/// [`mem::init_esp`](crate::esp32_utils::mem::init_esp) after `esp_hal::init()`.
pub fn stash_peripherals(p: Peripherals) {
	critical_section::with(|cs| PERIPHERALS.borrow(cs).set(Some(p)));
}

/// Collect the peripherals parked by [`stash_peripherals`]. Panics if they were
/// never stashed (i.e. `#[beet_esp::main]` was not used).
fn take_peripherals() -> Peripherals {
	critical_section::with(|cs| PERIPHERALS.borrow(cs).take()).expect(
		"peripherals not initialised — use #[beet_esp::main] before App::run",
	)
}

/// Start the embassy executor on `esp-rtos` using timer group 0. Call once,
/// after peripheral init, before spawning tasks or running an [`App`].
pub fn start_embassy(
	timg0: esp_hal::peripherals::TIMG0<'static>,
	sw: esp_hal::peripherals::SW_INTERRUPT<'static>,
) {
	let timg0 = TimerGroup::new(timg0);
	let sw_interrupt =
		esp_hal::interrupt::software::SoftwareInterruptControl::new(sw);
	esp_rtos::start(timg0.timer0, sw_interrupt.software_interrupt0);
}

/// Baseline runtime for an esp32 Bevy app: brings up the chip and embassy,
/// logs a startup banner, and installs a runner so [`App::run`] drives the
/// schedule on the embassy executor.
///
/// It is board-agnostic: it only ticks the schedule and keeps the runtime's
/// own peripherals, its timer, flash and radio. Each domain plugin (e.g.
/// [`LedPlugin`](crate::utils::led::LedPlugin)) claims the pins and buses its
/// board declares from [`Hardware`](crate::board::Hardware) and spawns its own
/// async driver via the [`async_bridge`](crate::esp32_utils::async_bridge)
/// using the [`Spawner`](embassy_executor::Spawner) resource. See
/// [`#[beet_esp::main]`](crate::main).
pub struct Esp32Plugin;

impl Plugin for Esp32Plugin {
	fn build(&self, app: &mut App) {
		// Back bevy's `Instant` with the esp-hal `SYSTIMER` *before* adding
		// `TimePlugin` below: that plugin samples `Instant::now()` while building
		// `Time`, and on this no_std target the clock has no backend until we
		// install one. Add `Esp32Plugin` first so nothing samples time earlier.
		install_bevy_clock();
		install_beet_sleep();
		app.add_systems(PreStartup, bring_up)
			.add_systems(Startup, || info!("esp32 bevy app started"))
			// Bevy's `Time`, ticked each frame off `Instant::now()` (backed by
			// `install_bevy_clock` above). Gives systems a `Res<Time>` instead of
			// a hand-rolled `Instant` compare.
			.install_types::<beet::exports::bevy::time::TimePlugin>()
			// the cfg-requirement machinery + this firmware's compiled surface, so
			// a pushed scene's `<RequireCfg cfg="feature:beet_esp/alvik"/>`
			// verifies against this build and fails loudly with the missing list.
			.install_types::<CrateCheckPlugin>()
			.init_resource::<FramePace>()
			.set_runner(esp_runner);
		#[cfg(feature = "flash_store")]
		app.register_type::<crate::flash_store::FlashStore>();
		app.world_mut().spawn(crate_registration!());
		// beet's async bridge (the `action` feature) needs a task spawner; on
		// no_std there's no default. Install the bevy-task-pool-backed one —
		// `insert_resource` overrides AsyncPlugin's panicking default regardless
		// of plugin order. See `async_utils` for why this pool and not embassy.
		#[cfg(feature = "action")]
		crate::esp32_utils::async_utils::install_async_spawner(app);
	}
}

/// Initialise the chip, start the embassy runtime, read the board's secrets
/// and park the radio as a non-send resource.
///
/// Exclusive so it can both call the hardware fns and `insert_non_send`. It runs
/// once in `PreStartup`, before any plugin's `Startup` split system claims a
/// peripheral. The chip's pin and bus handles are dropped: each is claimed
/// from [`Hardware`](crate::board::Hardware) instead. Calling `esp_hal::init`/[`start_embassy`] from a system (rather
/// than `main`) is the proven "run-then-start" order: the runner calls
/// `Executor::run` first, and this system runs inside the spawned tick task
/// before any embassy timer is awaited.
fn bring_up(world: &mut World) {
	// `esp_hal::init()` already ran in `mem::init_esp` (so PSRAM could be mapped
	// before the `World` was built); collect the peripherals it parked.
	let p = take_peripherals();
	start_embassy(p.TIMG0, p.SW_INTERRUPT);
	// the embassy half of beet's `time_ext::sleep` (see `install_beet_sleep`).
	let spawner = *world.non_send::<embassy_executor::Spawner>();
	spawn_driver(spawner, sleep_driver());
	// a debug probe's reset leaves the second core running, and a flash write is
	// refused beside it unless it is parked for as long
	let mut flash =
		esp_storage::FlashStorage::new(p.FLASH).multicore_auto_park();
	// the board's own secrets, read before any plugin's `Startup` needs one
	crate::esp32_utils::flash_secrets::insert_board_secrets(world, &mut flash);
	#[cfg(feature = "flash_store")]
	crate::flash_store::spawn_flash_store(spawner, flash);
	// the radio, removed by `WifiPlugin`
	#[cfg(feature = "wifi")]
	world.insert_non_send(p.WIFI);
}

/// Point bevy's monotonic [`Instant`] at the esp-hal `SYSTIMER`.
///
/// On this `no_std` target `bevy_platform`'s `Instant::now()` has no backend and
/// panics (it only auto-detects x86/aarch64 cycle counters). beet code paths
/// that time themselves — notably bevy's [`TimePlugin`](beet::exports::bevy::time::TimePlugin)
/// (it samples `Instant::now()` while initialising `Time` during `add_plugins`),
/// the router's `RequestLogger`, and the action layer — call it, so install an
/// elapsed-time getter backed by a monotonic clock.
///
/// Backed by [`esp_hal::time`] (the `SYSTIMER`), which is live the moment
/// `esp_hal::init` returns (in [`mem::init_esp`](crate::esp32_utils::mem::init_esp), before
/// `App::new()`) — *not* embassy's clock, which only starts at [`start_embassy`].
/// Called at the top of [`Esp32Plugin::build`], before it adds `TimePlugin`.
fn install_bevy_clock() {
	// `Instant` here is bevy_platform's, brought in via `use beet::prelude::*`
	// (beet_core re-exports `bevy::prelude::*`). Its `set_elapsed` hook lets us
	// back bevy's monotonic clock with the hardware timer on this no_std target.
	/// Monotonic microseconds since boot, from the esp-hal `SYSTIMER`.
	fn elapsed() -> core::time::Duration {
		core::time::Duration::from_micros(
			esp_hal::time::Instant::now()
				.duration_since_epoch()
				.as_micros(),
		)
	}
	// SAFETY: `elapsed` is a plain fn pointer with no shared mutable state; the
	// getter is installed once, before any `Instant::now()` can run.
	unsafe { Instant::set_elapsed(elapsed) };
}

/// The completion signal a sleeper awaits.
type SleepSignal = Arc<Signal<CriticalSectionRawMutex, ()>>;

/// Sleeps asked for since the [`sleep_driver`] last looked, each its duration
/// in µs and its signal. Unbounded, as what sleeps is, ie a proxy box's accept
/// loops each starting a head timeout: refusing one could only end it early,
/// expiring a timeout as it starts.
static NEW_SLEEPS: Mutex<
	CriticalSectionRawMutex,
	RefCell<Vec<(u64, SleepSignal)>>,
> = Mutex::new(RefCell::new(Vec::new()));

/// Wakes the [`sleep_driver`] to take the [`NEW_SLEEPS`].
static SLEEP_ADDED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Back beet's cross-platform [`time_ext::sleep`] with the embassy timer.
///
/// beet async tasks sleep through `time_ext::sleep`, notably a
/// [`PersistentSocket`]'s redial backoff and every `async_ext::timeout`, which
/// has no source on a bare target until one is installed (see
/// `time_ext::set_sleep`).
///
/// The hook must not await `embassy_time::Timer` directly: it is polled by a
/// *beet* task (a bevy-pool waker), and embassy's integrated timer queue panics
/// on foreign wakers. So the timer runs embassy-side ([`sleep_driver`]) and the
/// hook awaits a [`Signal`], which is executor-agnostic, the same bridge shape
/// as [`AsyncBridge`](crate::esp32_utils::async_bridge::AsyncBridge)'s replies.
fn install_beet_sleep() {
	time_ext::set_sleep(|duration| {
		let signal = Arc::new(Signal::new());
		NEW_SLEEPS.lock(|sleeps| {
			sleeps
				.borrow_mut()
				.push((duration.as_micros() as u64, signal.clone()))
		});
		SLEEP_ADDED.signal(());
		alloc::boxed::Box::pin(async move { signal.wait().await })
	})
	.unwrap_or_else(|_| warn!("a sleep source was already installed"));
}

/// Embassy side of [`install_beet_sleep`]: one task holding every pending
/// sleep's deadline, waking at the earliest, so concurrent sleeps never
/// serialize and never take a task slot each. A sleep whose sleeper has gone,
/// ie a timeout whose future finished first, is forgotten.
async fn sleep_driver() {
	let mut pending: Vec<(embassy_time::Instant, SleepSignal)> = Vec::new();
	loop {
		pending.retain(|(_, signal)| Arc::strong_count(signal) > 1);
		let next = pending.iter().map(|(deadline, _)| *deadline).min();
		let earliest = async {
			match next {
				Some(deadline) => Timer::at(deadline).await,
				None => core::future::pending().await,
			}
		};
		match select(SLEEP_ADDED.wait(), earliest).await {
			Either::First(()) => {
				let now = embassy_time::Instant::now();
				let added = NEW_SLEEPS.lock(|sleeps| sleeps.take());
				pending.extend(added.into_iter().map(|(micros, signal)| {
					(now + Duration::from_micros(micros), signal)
				}));
			}
			Either::Second(()) => {
				let now = embassy_time::Instant::now();
				pending.retain(|(deadline, signal)| match *deadline <= now {
					true => {
						// a sleeper is a task, whose waking brings the frame
						signal.signal(());
						false
					}
					false => true,
				});
			}
		}
	}
}

/// Bevy runner: hands the schedule to the embassy executor and runs forever, so
/// callers just write `App::new()...run()`. The embassy
/// [`Spawner`](embassy_executor::Spawner) is exposed as a non-send resource so
/// domain plugins can spawn their own async drivers.
fn esp_runner(mut app: App) -> AppExit {
	app.finish();
	app.cleanup();

	static EXECUTOR: StaticCell<Executor> = StaticCell::new();
	let executor = EXECUTOR.init(Executor::new());
	executor.run(move |spawner| {
		app.insert_non_send(spawner);
		// Generic tick: advance the schedule, then rest as its pace says.
		spawn_driver(spawner, async move {
			#[cfg(feature = "action")]
			let frames = {
				let frames = app
					.world()
					.get_resource::<FrameWaker>()
					.cloned()
					.unwrap_or_default();
				// a task or a request woken between frames ends the rest
				frames.relay(wake_runner);
				frames
			};
			loop {
				// a wake before this update is answered by it
				frame_pace::clear_wake();
				#[cfg(feature = "action")]
				frames.clear();
				app.update();
				#[cfg(feature = "action")]
				let is_due = frames.take();
				#[cfg(not(feature = "action"))]
				let is_due = false;
				let pace = *app.world().resource::<FramePace>();
				pace.next_frame(is_due).await;
			}
		});
	})
}
