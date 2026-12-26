//! The M5StickS3, declared: its pins, flash, power chip, display and
//! buttons, and the bindings it ships.
mod pm1;
use crate::surface::*;
use beet::exports::bevy::math::UVec2;
use beet::prelude::material::classes;
use beet::prelude::*;
pub use pm1::*;

/// The M5StickS3 by M5Stack: an ESP32-S3-PICO-1 with 8 MB of flash and 8 MB of
/// octal PSRAM, an [`M5Pm1`] power chip on I2C powering a 135 by 240
/// ST7789 on SPI, a front and a side button on GPIOs and the power chip's
/// own power button.
///
/// Its entity is its display, the surface of every document beneath it, so
/// `<M5StickS3><HttpServer ..></M5StickS3>` shows each scene pushed to that
/// server, its buttons the document's through the board's
/// [bindings](Self::bindings). [`M5StickS3Plugin`] brings its parts up.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component, Default)]
pub struct M5StickS3;

impl M5StickS3 {
	/// The flash, in bytes.
	pub const FLASH: usize = 8 * 1024 * 1024;
	/// The flash layout, its secrets in the last 64 KiB.
	pub const PARTITIONS: &'static [u8] =
		include_bytes!("../../../boards/m5-stick-s3/partitions.csv");
	/// The power chip, on I2C0 at SDA G47 and SCL G48, its GPIO2 the
	/// display's rail.
	pub const POWER_CHIP: M5Pm1 = M5Pm1 {
		sda: 47,
		scl: 48,
		display_rail: Some(2),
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

	/// The display, portrait, at 40 MHz on SCK G40, MOSI G39, CS G41, DC G45
	/// and RST G21, its backlight on G38.
	pub fn display() -> SpiPixelDisplay {
		SpiPixelDisplay {
			model: PixelDisplayModel::St7789,
			size: UVec2::new(135, 240),
			offset: UVec2::new(52, 40),
			inverted: true,
			frequency_hz: 40_000_000,
			pins: SpiPixelDisplayPins {
				sck: 40,
				mosi: 39,
				cs: 41,
				dc: 45,
				reset: 21,
				backlight: Some(38),
			},
		}
	}

	/// The board's default bindings, the rule set on its display, so they
	/// reach the documents it shows and no other surface's: the side button
	/// walks focus and the power button walks it back, the front button
	/// activates the focused element through [`PrimaryInput`], and the side
	/// button is [`SecondaryInput`], a document's second action winning it
	/// over the walk.
	///
	/// A page longer than the display scrolls to what they press, see
	/// [`RevealClaims`], since none of them scrolls it.
	pub fn bindings() -> RuleSet {
		let mut rule_set = RuleSet::default()
			.with_rule(
				Rule::new()
					.with_selector(Selector::class(classes::PAGE))
					.with_origin(RuleOrigin::UserAgent)
					.with_value(properties::OverflowYProp, Overflow::Auto),
			)
			.with_rule(
				Rule::new()
					.with_selector(Selector::state(ElementState::Focused))
					.with_origin(RuleOrigin::UserAgent)
					.with_token(Activate, PrimaryInput)
					.expect("both tokens hold a binding"),
			);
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

	/// Gives `stick` its parts: the display and the board's bindings on the
	/// entity itself, the power chip and buttons as its children.
	fn assemble(world: &mut World, stick: Entity) {
		let display = Self::display();
		let size = display.size;
		world.entity_mut(stick).insert((
			display,
			PixelBuffer::new(size, PixelFormat::Rgb565),
			SurfaceRef(stick),
			Self::bindings(),
			RevealClaims,
			// the page's rules reach an element, its overflow among them
			Element::new("body"),
			Classes::new([classes::PAGE]),
		));
		let chip = world
			.spawn((Name::new("power chip"), Self::POWER_CHIP, ChildOf(stick)))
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

/// Observer: assembles each [`M5StickS3`] added outside an [`Inert`] tree,
/// ie a load check, which claims no hardware.
fn assemble_stick(ev: On<Add<M5StickS3>>, mut commands: Commands) {
	let stick = ev.entity;
	// asked once the command applies, so the tree is whole
	commands.queue(move |world: &mut World| {
		if !Inert::holds(world, stick) {
			M5StickS3::assemble(world, stick);
		}
	});
}

/// The M5StickS3's drivers: [`SurfacePlugin`], and its power chip brought up
/// before its display and read each frame, for the [`M5StickS3`] an entry
/// declares.
pub struct M5StickS3Plugin;

impl Plugin for M5StickS3Plugin {
	fn build(&self, app: &mut App) {
		app.add_plugins(SurfacePlugin)
			.register_type::<M5StickS3>()
			.add_observer(assemble_stick)
			.add_systems(
				PreUpdate,
				attach_power_chips.before(attach_pixel_displays),
			)
			.add_systems(Update, read_power_chips.before(debounce_buttons));
	}
}

// the document is a scene with event scripts
#[cfg(all(test, feature = "scene_server", feature = "quickjs"))]
mod test {
	use super::*;
	use crate::esp32_utils::async_utils::install_async_spawner;
	use crate::scene::prelude::EspScenePlugin;
	use beet::exports::bevy::math::IRect;
	use beet::exports::bevy::math::IVec2;
	use beet::exports::bevy::time::TimePlugin;

	/// beet's counter, the document its site serves, as the one pushed.
	const COUNTER: &str =
		include_str!("../../../../beet/site/routes/docs/design/counter.bsx");

	/// The stick showing nothing, its display up. Claims the board's
	/// hardware, so one test holds it.
	fn stick() -> (App, Entity) {
		let mut app = App::new();
		app.add_plugins((TimePlugin, EspScenePlugin, M5StickS3Plugin))
			.install_types::<RecordPlugin>();
		install_async_spawner(&mut app);
		let stick = app.world_mut().spawn(M5StickS3).id();
		app.world_mut().flush();
		settle(&mut app);
		(app, stick)
	}

	/// Shows [`COUNTER`] on `stick`, painted and sent whole.
	fn show_counter(app: &mut App, stick: Entity) {
		BeetSceneRoot::load(
			app.world_mut(),
			&MediaBytes::new_bsx(COUNTER),
			Some(stick),
		)
		.unwrap();
		settle(app);
	}

	/// The mean time a frame takes with nothing changing.
	fn still_frame(app: &mut App) -> Duration {
		const FRAMES: u32 = 50;
		let start = embassy_time::Instant::now();
		for _ in 0..FRAMES {
			app.update();
		}
		Duration::from_micros(start.elapsed().as_micros()) / FRAMES
	}

	/// Runs the frames an event script's record write takes to paint, then
	/// those of whatever fades that started, ie a focused button's.
	fn settle(app: &mut App) {
		for _ in 0..4 {
			app.update();
		}
		while app
			.world_mut()
			.query::<&VisualTransition>()
			.iter(app.world())
			.any(VisualTransition::is_animating)
		{
			app.update();
		}
	}

	/// Presses and releases the control `name` of `display`, as a button's
	/// driver does, then settles.
	fn press(app: &mut App, display: Entity, name: &str) {
		let control = app
			.world_mut()
			.query::<(Entity, &Control, &ControlOf)>()
			.iter(app.world())
			.find(|(_, control, surface)| {
				surface.0 == display && control.name().as_str() == name
			})
			.map(|(entity, ..)| entity)
			.unwrap();
		app.world_mut().trigger(ControlInput::new(control, 1.));
		app.world_mut().trigger(ControlInput::new(control, 0.));
		settle(app);
	}

	/// How far `display`'s page is scrolled, which layout leaves out.
	fn scrolled(app: &App, display: Entity) -> IVec2 {
		app.world().get::<ScrollPosition>(display).unwrap().offset
	}

	/// The count's text and the rectangle it is drawn in on `display`.
	fn count(app: &mut App, display: Entity) -> (String, IRect) {
		let offset = scrolled(app, display);
		let (count, text) = app
			.world_mut()
			.query_filtered::<(Entity, &Value), With<FieldRef>>()
			.single(app.world())
			.map(|(entity, value)| (entity, value.to_string()))
			.unwrap();
		let rect = app
			.world_mut()
			.query::<&InlineRects>()
			.iter(app.world())
			.flat_map(|spans| spans.0.iter())
			.find(|(span, _)| *span == count)
			.map(|(_, rect)| *rect)
			.unwrap();
		(
			text,
			IRect::from_corners(rect.min - offset, rect.max - offset),
		)
	}

	/// Whether each of the buttons and the count is on `display` whole.
	fn in_view(app: &mut App, display: Entity) -> Vec<bool> {
		let offset = scrolled(app, display);
		let height = M5StickS3::display().size.y as i32;
		let count = count(app, display).1;
		app.world_mut()
			.query::<(&Element, &LayoutRect)>()
			.iter(app.world())
			.filter(|(element, _)| element.tag() == "button")
			.map(|(_, rect)| (rect.0.min.y - offset.y, rect.0.max.y - offset.y))
			.chain([(count.min.y, count.max.y)])
			.map(|(top, bottom)| top >= 0 && bottom <= height)
			.collect()
	}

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
		let (mut app, display) = stick();
		let empty = still_frame(&mut app);
		show_counter(&mut app, display);
		let still = still_frame(&mut app);
		in_view(&mut app, display).xpect_eq(vec![true; 3]);
		info!("a still frame: {empty:?} empty, {still:?} showing the counter");
		(still < empty + Duration::from_millis(10)).xpect_true();
		let width = M5StickS3::display().size.x as usize;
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
	}
}
