//! The M5StickS3, declared: its pins, flash, power chip, display and
//! buttons, and the bindings it ships.
mod pm1;
use crate::board::*;
use crate::surface::*;
use beet::exports::bevy::math::UVec2;
use beet::prelude::*;
use esp_hal::psram::FlashFreq;
use esp_hal::psram::PsramConfig;
use esp_hal::psram::PsramMode;
use esp_hal::psram::PsramSize;
use esp_hal::psram::SpiRamFreq;
pub use pm1::*;

/// The M5StickS3 by M5Stack: an ESP32-S3-PICO-1 with 8 MB of flash and 8 MB of
/// octal PSRAM, an [`M5Pm1`] power chip on I2C powering a 135 by 240
/// ST7789 on SPI, a front and a side button on GPIOs and the power chip's
/// own power button.
///
/// Its entity is its display, the surface of every document beneath it, so
/// `<M5StickS3><HttpServer ..></M5StickS3>` shows each scene pushed to that
/// server, its buttons the document's through the board's
/// [rules](DisplayBoard::rules). [`M5StickS3Plugin`] brings its parts up.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component, Default)]
pub struct M5StickS3;

impl M5StickS3 {
	/// The flash, in bytes.
	pub const FLASH: usize = 8 * 1024 * 1024;
	/// The flash layout, its secrets in the last 64 KiB.
	#[cfg(feature = "flash_store")]
	pub const PARTITIONS: &'static [u8] =
		include_bytes!("../../../boards/m5-stick-s3/partitions.csv");
	/// The flash layout without a store, its secrets in the last 64 KiB.
	#[cfg(not(feature = "flash_store"))]
	pub const PARTITIONS: &'static [u8] =
		include_bytes!("../../../boards/m5-stick-s3/partitions-storeless.csv");
	/// The bus its power chip and sensors share.
	pub const BUS: I2cBus = I2cBus {
		sda: 47,
		scl: 48,
		frequency_hz: 100_000,
	};
	/// The power chip, its GPIO2 the display's rail.
	pub const POWER_CHIP: M5Pm1 = M5Pm1 {
		display_rail: Some(2),
	};
	/// The pins the chip keeps for itself: 19 and 20 its USB-Serial-JTAG, the
	/// probe's link, and 26 to 37 the flash and octal PSRAM.
	pub const RESERVED_PINS: &'static [u8] =
		&[19, 20, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37];
	/// Its PSRAM, at the 80 MHz M5Stack runs it.
	pub const PSRAM: PsramConfig = PsramConfig {
		mode: PsramMode::OctalSpi,
		size: PsramSize::AutoDetect,
		core_clock: None,
		flash_frequency: FlashFreq::FlashFreq80m,
		ram_frequency: SpiRamFreq::Freq80m,
	};
	/// No addressable LED: G48, the DevKit's, is the power chip's clock here.
	pub const LED: Option<u8> = None;
	/// The front button, the board's `ButtonA`.
	pub const FRONT_BUTTON: u8 = 11;
	/// The side button, the board's `ButtonB`.
	pub const SIDE_BUTTON: u8 = 12;
	/// The front button's control.
	pub const BUTTON_A: &'static str = "ButtonA";
	/// The side button's control.
	pub const BUTTON_B: &'static str = "ButtonB";
	/// The power button's control.
	pub const POWER: &'static str = "Power";
}

impl DisplayBoard for M5StickS3 {
	/// The display, portrait, at 40 MHz on SCK G40, MOSI G39, CS G41, DC G45
	/// and RST G21, its backlight on G38.
	fn display() -> SpiPixelDisplay {
		SpiPixelDisplay {
			model: PixelDisplayModel::St7789,
			size: UVec2::new(135, 240),
			offset: UVec2::new(52, 40),
			inverted: true,
			blue_first: false,
			frequency_hz: 40_000_000,
			pins: SpiPixelDisplayPins {
				sck: 40,
				mosi: 39,
				cs: 41,
				dc: 45,
				reset: Some(21),
				backlight: Some(38),
			},
		}
	}

	/// The [`page_rules`] and the board's bindings: the side button
	/// walks focus and the power button walks it back, the front button
	/// activates the focused element through [`PrimaryInput`], and the side
	/// button is [`SecondaryInput`], a document's second action winning it
	/// over the walk.
	///
	/// A page longer than the display scrolls to what they press, see
	/// [`RevealClaims`], since none of them scrolls it.
	fn rules() -> RuleSet {
		let mut rule_set =
			page_rules().with_rule(PrimaryInput::activates_focused());
		rule_set.default_rule_mut().push_declarations(
			Rule::new()
				.with_value(FocusNext, ControlBinding::new(Self::BUTTON_B))
				.with_value(FocusPrevious, ControlBinding::new(Self::POWER))
				.with_value(PrimaryInput, ControlBinding::new(Self::BUTTON_A))
				.with_value(
					SecondaryInput,
					ControlBinding::new(Self::BUTTON_B),
				),
		);
		rule_set
	}

	/// Gives `stick` its buttons, its bus a child holding the power chip.
	fn assemble(world: &mut World, stick: Entity) {
		let bus = world
			.spawn((Name::new("i2c bus"), Self::BUS, ChildOf(stick)))
			.id();
		let chip = world
			.spawn((Name::new("power chip"), Self::POWER_CHIP, ChildOf(bus)))
			.id();
		world.spawn((
			Name::new("power button"),
			SurfaceButton::new(Self::POWER, stick),
			Pm1PowerButton,
			ChildOf(chip),
		));
		world.spawn((
			Name::new("front button"),
			SurfaceButton::new(Self::BUTTON_A, stick),
			GpioButton {
				pin: Self::FRONT_BUTTON,
			},
			ChildOf(stick),
		));
		world.spawn((
			Name::new("side button"),
			SurfaceButton::new(Self::BUTTON_B, stick),
			GpioButton {
				pin: Self::SIDE_BUTTON,
			},
			ChildOf(stick),
		));
	}
}

/// The M5StickS3's drivers: [`SurfacePlugin`], and its power chip brought up
/// before its display and read each frame, for the [`M5StickS3`] an entry
/// declares.
pub struct M5StickS3Plugin;

impl Plugin for M5StickS3Plugin {
	fn build(&self, app: &mut App) {
		app.add_plugins((
			SurfacePlugin,
			DisplayBoardPlugin::<M5StickS3>::default(),
		))
		.add_systems(
			PreUpdate,
			// read by the frame, the chip remembering a press for as long as
			// one takes, and brought up before what it powers
			drive_power_chips
				.before(attach_pixel_displays)
				.before(press_buttons),
		);
	}
}

// the document is a scene with event scripts
#[cfg(all(test, feature = "scene_server", feature = "quickjs"))]
mod test {
	use super::*;
	use crate::surface::counter_test::*;
	use beet::exports::bevy::math::IRect;
	use beet::exports::bevy::math::IVec2;

	/// Presses and releases the button of `control` on `display`, as its driver
	/// tells of it.
	fn edges(app: &mut App, display: Entity, control: &str) {
		app.world_mut()
			.query::<(&SurfaceButton, &mut ButtonEdges)>()
			.iter_mut(app.world_mut())
			.filter(|(button, _)| {
				button.surface == display && button.control.as_str() == control
			})
			.for_each(|(_, mut edges)| edges.0.extend([true, false]));
	}


	/// [`edges`], then settles.
	fn press(app: &mut App, display: Entity, name: &str) {
		edges(app, display, name);
		settle(app);
	}

	/// The frame `display` shows, its bytes.
	fn frame(app: &App, display: Entity) -> Vec<u8> {
		app.world()
			.get::<PixelBuffer>(display)
			.unwrap()
			.bytes()
			.to_vec()
	}

	/// Whether `after` differs from `before`, both rgb565 frames `width`
	/// wide, and only inside `rect`.
	fn changed_inside(
		before: &[u8],
		after: &[u8],
		width: usize,
		rect: IRect,
	) -> bool {
		let mut changed = false;
		for (index, (old, new)) in
			before.chunks(2).zip(after.chunks(2)).enumerate()
		{
			if old == new {
				continue;
			}
			changed = true;
			let pos =
				IVec2::new((index % width) as i32, (index / width) as i32);
			if !rect.contains(pos) {
				return false;
			}
		}
		changed
	}

	/// The count the document's script wrote is the count shown: the front
	/// button adds and the side takes away, each press repainting the count
	/// alone and sending only its rectangle to the display, and the power
	/// chip reads the USB the test runs over. While nothing changes, the
	/// page's frames cost about what an empty display's do. The count and both
	/// buttons are on the display, the words above them scrolled away.
	#[beet::test]
	fn the_buttons_move_the_count_and_send_it_alone() {
		let (mut app, display) = board::<M5StickS3>(M5StickS3Plugin);
		let empty = still_frame(&mut app);
		show_counter(&mut app, display);
		let still = still_frame(&mut app);
		in_view(&mut app, display).xpect_eq(vec![true; 3]);
		info!("a still frame: {empty:?} empty, {still:?} showing the counter");
		let width = M5StickS3::display().size.x as usize;
		for name in ["the first press", "the second", "the third"] {
			let shown = time_press(&mut app, display, name, |app| {
				edges(app, display, M5StickS3::BUTTON_A)
			});
			(shown < Duration::from_millis(400)).xpect_true();
			settle(&mut app);
		}
		// as many as a long frame holds
		for _ in 0..3 {
			edges(&mut app, display, M5StickS3::BUTTON_A);
		}
		settle(&mut app);
		count(&mut app, display).0.xpect_eq("6");
		for _ in 0..3 {
			edges(&mut app, display, M5StickS3::BUTTON_B);
		}
		settle(&mut app);
		for _ in 0..3 {
			press(&mut app, display, M5StickS3::BUTTON_B);
		}
		// a first press focuses its button as a click does, repainting both
		press(&mut app, display, M5StickS3::BUTTON_A);
		count(&mut app, display).0.xpect_eq("1");
		// so the second shows the count's change alone
		let before = frame(&app, display);
		press(&mut app, display, M5StickS3::BUTTON_A);
		let (text, rect) = count(&mut app, display);
		text.xpect_eq("2");
		changed_inside(&before, &frame(&app, display), width, rect)
			.xpect_true();
		let flush = app
			.world()
			.get::<PixelDisplayFlush>(display)
			.unwrap()
			.0
			.clone();
		flush.is_empty().xpect_false();
		flush
			.iter()
			.all(|region| region.union(rect) == rect)
			.xpect_true();
		// the side button's claim, `SecondaryInput`, wins it over the walk
		press(&mut app, display, M5StickS3::BUTTON_B);
		press(&mut app, display, M5StickS3::BUTTON_B);
		count(&mut app, display).0.xpect_eq("0");
		let sources = *app
			.world_mut()
			.query::<&PowerSources>()
			.single(app.world())
			.unwrap();
		sources.usb.xpect_true();
		(still < empty + Duration::from_millis(10)).xpect_true();
	}
}
