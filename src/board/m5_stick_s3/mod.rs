//! The M5StickS3, declared: its pins, flash, power chip, display and
//! buttons, and the bindings it ships.
mod pm1;
use crate::surface::*;
use beet::exports::bevy::math::UVec2;
use beet::prelude::*;
pub use pm1::*;

/// The M5StickS3 by M5Stack: an ESP32-S3-PICO-1 with 8 MB of flash and 8 MB of
/// octal PSRAM, an [`M5Pm1`] power chip on I2C powering a 135 by 240
/// ST7789 on SPI, a front and a side button on GPIOs and the power chip's
/// own power button.
///
/// [`M5StickS3::spawn`] declares it as entities, which [`M5StickS3Plugin`]
/// brings up as each is added.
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
	pub fn bindings() -> RuleSet {
		let mut rule_set = RuleSet::default().with_rule(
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

	/// Spawns the board's parts, returning its display, the surface a
	/// document is a child of and its buttons press the controls of, holding
	/// the board's [bindings](Self::bindings).
	pub fn spawn(world: &mut World) -> Entity {
		// the power chip first, since the display has no power without it
		let chip = world
			.spawn((Name::new("power chip"), Self::POWER_CHIP))
			.id();
		let display = Self::display();
		let size = display.size;
		let display = world
			.spawn((
				Name::new("display"),
				display,
				PixelBuffer::new(size, PixelFormat::Rgb565),
				SurfaceRef::self_referential(),
				Self::bindings(),
			))
			.id();
		world.spawn((
			Name::new("front button"),
			Button::new(Self::BUTTON_A, display),
			GpioButton {
				pin: Self::FRONT_BUTTON,
			},
		));
		world.spawn((
			Name::new("side button"),
			Button::new(Self::BUTTON_B, display),
			GpioButton {
				pin: Self::SIDE_BUTTON,
			},
		));
		world.spawn((
			Name::new("power button"),
			Button::new(Self::POWER, display),
			Pm1PowerButton,
			ChildOf(chip),
		));
		display
	}
}

/// The M5StickS3's drivers: [`SurfacePlugin`], and its power chip brought up
/// before its display and read each frame. Spawn the board with
/// [`M5StickS3::spawn`].
pub struct M5StickS3Plugin;

impl Plugin for M5StickS3Plugin {
	fn build(&self, app: &mut App) {
		app.add_plugins(SurfacePlugin)
			.add_systems(
				PreUpdate,
				attach_power_chips.before(attach_pixel_displays),
			)
			.add_systems(Update, read_power_chips.before(debounce_buttons));
	}
}

#[cfg(test)]
mod test {
	use super::*;
	use beet::exports::bevy::math::IRect;
	use beet::exports::bevy::math::IVec2;
	use beet::exports::bevy::time::TimePlugin;
	use beet::prelude::material::MaterialStylePlugin;
	use beet::prelude::material::classes;

	/// The stick brought up with the counter on its display, painted and sent
	/// whole. Claims the board's hardware, so one test holds it.
	fn stick() -> (App, Entity) {
		let mut app = App::new();
		app.add_plugins((
			TimePlugin,
			M5StickS3Plugin,
			MaterialStylePlugin::default(),
			CounterPlugin,
		));
		let display = M5StickS3::spawn(app.world_mut());
		app.world_mut()
			.entity_mut(display)
			.insert(Classes::new([classes::PAGE]))
			.with_child(counter());
		app.update();
		app.update();
		(app, display)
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
		app.update();
	}

	/// The count's text and its rectangle.
	fn count(app: &mut App) -> (String, IRect) {
		let world = app.world_mut();
		let children = world
			.query_filtered::<&Children, With<Count>>()
			.single(world)
			.unwrap()
			.to_vec();
		let text = children[0];
		(
			world.get::<Value>(text).unwrap().to_string(),
			world.get::<LayoutRect>(text).unwrap().0,
		)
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

	/// The front button adds and the side takes away, each press repainting
	/// the count alone and sending only its rectangle to the display, and the
	/// power chip reads the USB the test runs over.
	#[beet::test]
	fn the_buttons_move_the_count_and_send_it_alone() {
		let (mut app, display) = stick();
		let width = M5StickS3::display().size.x as usize;
		// a first press focuses its button as a click does, repainting both
		press(&mut app, display, M5StickS3::BUTTON_A);
		count(&mut app).0.xpect_eq("1");
		// so the second shows the count's change alone
		let before = frame(&app, display);
		press(&mut app, display, M5StickS3::BUTTON_A);
		let (text, rect) = count(&mut app);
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
		count(&mut app).0.xpect_eq("0");
		let sources = *app
			.world_mut()
			.query::<&PowerSources>()
			.single(app.world())
			.unwrap();
		sources.usb.xpect_true();
	}
}
