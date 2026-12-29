//! The M5CoreS3, declared: its pins, flash, power, display and touch.
mod power;
use crate::board::*;
use crate::esp32_utils::frame_pace::FramePace;
use crate::surface::*;
use beet::exports::bevy::math::UVec2;
use beet::prelude::material::classes;
use beet::prelude::*;
use core::time::Duration;
use esp_hal::psram::FlashFreq;
use esp_hal::psram::PsramConfig;
use esp_hal::psram::PsramMode;
use esp_hal::psram::PsramSize;
use esp_hal::psram::SpiRamFreq;
pub use power::*;

/// The M5CoreS3 by M5Stack: an ESP32-S3 with 16 MB of flash and 8 MB of quad
/// PSRAM, a 320 by 240 ILI9342 on SPI under an [`Ft6336u`] touch controller,
/// and the [`CoreS3Power`] chips holding its rails, resets and backlight.
///
/// Its entity is its display, the surface of every document beneath it, so
/// `<M5CoreS3><HttpServer ..></M5CoreS3>` shows each scene pushed to that
/// server, a finger on it the page's pointer. [`M5CoreS3Plugin`] brings its
/// parts up.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component, Default)]
pub struct M5CoreS3;

impl M5CoreS3 {
	/// The flash, in bytes.
	pub const FLASH: usize = 16 * 1024 * 1024;
	/// The flash layout, its secrets in the last 64 KiB.
	pub const PARTITIONS: &'static [u8] =
		include_bytes!("../../../boards/m5-core-s3/partitions.csv");
	/// The pins the chip keeps for itself: 19 and 20 its USB-Serial-JTAG, the
	/// probe's link, and 26 to 32 the flash and quad PSRAM, which leaves the
	/// display 35 to 37.
	pub const RESERVED_PINS: &'static [u8] =
		&[19, 20, 26, 27, 28, 29, 30, 31, 32];
	/// Its PSRAM, never probed as octal, which would drive the display's
	/// pins, at the 80 MHz M5Stack runs it.
	pub const PSRAM: PsramConfig = PsramConfig {
		mode: PsramMode::QuadSpi,
		size: PsramSize::AutoDetect,
		core_clock: None,
		flash_frequency: FlashFreq::FlashFreq80m,
		ram_frequency: SpiRamFreq::Freq80m,
	};
	/// No addressable LED.
	pub const LED: Option<u8> = None;
	/// The bus its power chips, touch controller and sensors share.
	pub const BUS: I2cBus = I2cBus {
		sda: 12,
		scl: 11,
		frequency_hz: 400_000,
	};

	/// The display, landscape, at 40 MHz on SCK G36, MOSI G37, CS G3 and DC
	/// G35, its reset and backlight held by [`CoreS3Power`], which says which
	/// ILI9342 it is.
	pub fn display() -> SpiPixelDisplay {
		SpiPixelDisplay {
			model: PixelDisplayModel::Ili9342C,
			size: UVec2::new(320, 240),
			offset: UVec2::ZERO,
			inverted: true,
			blue_first: true,
			frequency_hz: 40_000_000,
			pins: SpiPixelDisplayPins {
				sck: 36,
				mosi: 37,
				cs: 3,
				dc: 35,
				reset: None,
				backlight: None,
			},
		}
	}

	/// The board's default rules, set on its display: a page longer than it
	/// scrolls.
	pub fn rules() -> RuleSet {
		RuleSet::default().with_rule(
			Rule::new()
				.with_selector(Selector::class(classes::PAGE))
				.with_origin(RuleOrigin::UserAgent)
				.with_value(properties::OverflowYProp, Overflow::Auto),
		)
	}

	/// Gives `core` its parts: the display and the board's rules on the
	/// entity itself, its bus a child holding the power and touch chips.
	fn assemble(world: &mut World, core: Entity) {
		let display = Self::display();
		let size = display.size;
		world.entity_mut(core).insert((
			display,
			PixelBuffer::new(size, PixelFormat::Rgb565),
			SurfaceRef(core),
			Self::rules(),
			RevealClaims,
			Finger::default(),
			// the page's rules reach an element, its overflow among them
			Element::new("body"),
			Classes::new([classes::PAGE]),
		));
		world.spawn((
			Name::new("i2c bus"),
			Self::BUS,
			ChildOf(core),
			children![
				(Name::new("power chips"), CoreS3Power { display: core }),
				(Name::new("touch controller"), Ft6336u { surface: core }),
			],
		));
	}
}

/// Observer: assembles each [`M5CoreS3`] added outside an [`Inert`] tree, ie a
/// load check, which claims no hardware.
fn assemble_core(ev: On<Add<M5CoreS3>>, mut commands: Commands) {
	let core = ev.entity;
	// asked once the command applies, so the tree is whole
	commands.queue(move |world: &mut World| {
		if !Inert::holds(world, core) {
			M5CoreS3::assemble(world, core);
		}
	});
}

/// The M5CoreS3's drivers: [`TouchPlugin`] and its bus, the power up before
/// the display and the backlight lit after it, for the [`M5CoreS3`] an entry
/// declares.
pub struct M5CoreS3Plugin;

impl Plugin for M5CoreS3Plugin {
	fn build(&self, app: &mut App) {
		app.add_plugins(TouchPlugin)
			// a page moves when a finger, a request or a timer moves it
			.insert_resource(FramePace::Reactive(Duration::from_millis(100)))
			.register_type::<M5CoreS3>()
			.add_observer(assemble_core)
			.add_systems(
				PreUpdate,
				// `TouchPlugin` brings the display up between them
				(
					(attach_i2c_buses, power_up)
						.chain()
						.before(attach_pixel_displays)
						.before(attach_touch_controllers),
					light_backlights.after(attach_pixel_displays),
				),
			);
	}
}

// the document is a scene with event scripts
#[cfg(all(test, feature = "scene_server", feature = "quickjs"))]
mod test {
	use super::*;
	use crate::surface::counter_test::*;
	use beet::exports::bevy::math::IVec2;

	/// A finger through `points` and lifted, all within a frame.
	fn finger(app: &mut App, core: Entity, points: &[IVec2]) {
		let lifted = points
			.iter()
			.map(|point| Some(point.as_uvec2()))
			.chain([None]);
		for position in lifted {
			app.world_mut()
				.entity_mut(core)
				.trigger(Touch::new(position));
		}
	}

	/// The middles of the counter's buttons, More and Less.
	fn middles(app: &mut App, core: Entity) -> [IVec2; 2] {
		let buttons = buttons(app, core);
		[buttons[0].center(), buttons[1].center()]
	}

	/// The board comes up whole: its chips answer as themselves, the display
	/// says which controller it is and is lit, and no finger is on the glass.
	/// A finger scrolls the page to the buttons, and each tap on one moves the
	/// count, however many fall within a frame.
	#[beet::test]
	fn a_touch_moves_the_count() {
		let (mut app, core) = board::<M5CoreS3>(M5CoreS3Plugin);
		let model = app.world().get::<SpiPixelDisplay>(core).unwrap().model;
		info!("the display is an {model:?}");
		let bus = *app
			.world_mut()
			.query::<&I2cDriver>()
			.single(app.world())
			.unwrap();
		CoreS3Power::is_lit(bus).unwrap().xpect_true();
		app.world()
			.get::<Finger>(core)
			.unwrap()
			.position()
			.xpect_eq(None);
		// the glass is being read
		app.world_mut()
			.query::<&WatchedTouch>()
			.iter(app.world())
			.count()
			.xpect_eq(1);

		let empty = still_frame(&mut app);
		show_counter(&mut app, core);
		let still = still_frame(&mut app);
		info!("a still frame: {empty:?} empty, {still:?} showing the counter");
		// the page is longer than the display, so up it goes
		let [from, to] = [200, 20].map(|y| IVec2::new(160, y));
		finger(&mut app, core, &[from, from - IVec2::Y * 12, to]);
		settle(&mut app);
		(scrolled(&app, core).y > 0).xpect_true();
		in_view(&mut app, core).xpect_eq(vec![true; 3]);

		for name in ["the first tap", "the second", "the third"] {
			let [more, _] = middles(&mut app, core);
			let shown = time_press(&mut app, core, name, |app| {
				finger(app, core, &[more])
			});
			(shown < Duration::from_millis(600)).xpect_true();
			settle(&mut app);
		}
		let [_, less] = middles(&mut app, core);
		for _ in 0..2 {
			finger(&mut app, core, &[less]);
		}
		settle(&mut app);
		count(&mut app, core).0.xpect_eq("1");
		(still < empty + Duration::from_millis(10)).xpect_true();
	}
}
