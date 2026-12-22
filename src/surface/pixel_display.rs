//! A display on SPI showing the [`PixelBuffer`] on its entity, sent the
//! rectangles each frame repainted and nothing else.
use crate::board::Hardware;
use alloc::boxed::Box;
use beet::exports::bevy::math::IRect;
use beet::exports::bevy::math::IVec2;
use beet::exports::bevy::math::UVec2;
use beet::prelude::*;
use embedded_graphics_core::pixelcolor::Rgb565;
use embedded_graphics_core::pixelcolor::raw::RawU16;
use embedded_hal_bus::spi::ExclusiveDevice;
use esp_hal::Blocking;
use esp_hal::delay::Delay;
use esp_hal::gpio::Level;
use esp_hal::gpio::Output;
use esp_hal::gpio::OutputConfig;
use esp_hal::peripherals::SPI2;
use esp_hal::spi::Mode;
use esp_hal::spi::master::Spi;
use esp_hal::time::Rate;
use mipidsi::interface::SpiInterface;
use mipidsi::models::ST7789;
use mipidsi::options::ColorInversion;

/// A display on the SPI2 bus, the [`PixelBuffer`] on its entity the frame it
/// shows: a board declares its controller, geometry and pins, and
/// [`attach_pixel_displays`] claims them from [`Hardware`] and brings it up.
#[derive(Debug, Clone, PartialEq, Component, Reflect)]
#[reflect(Component)]
#[require(PixelDisplayFlush)]
pub struct SpiPixelDisplay {
	/// The display's controller.
	pub model: PixelDisplayModel,
	/// The visible pixels, as the surface's size.
	pub size: UVec2,
	/// Where the visible pixels sit in the controller's memory.
	pub offset: UVec2,
	/// Whether the controller inverts every color, as the M5StickS3's does.
	pub inverted: bool,
	/// The bus clock, in hertz.
	pub frequency_hz: u32,
	/// The pins it is wired to.
	pub pins: SpiPixelDisplayPins,
}

/// A display's controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Reflect)]
pub enum PixelDisplayModel {
	/// Sitronix ST7789, the M5StickS3's.
	St7789,
}

/// The pins of an [`SpiPixelDisplay`], by GPIO number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Reflect)]
pub struct SpiPixelDisplayPins {
	/// The clock.
	pub sck: u8,
	/// Data out.
	pub mosi: u8,
	/// Chip select.
	pub cs: u8,
	/// Data or command.
	pub dc: u8,
	/// The controller's reset.
	pub reset: u8,
	/// The backlight, held high, where the board drives it from a pin.
	pub backlight: Option<u8>,
}

/// The rectangles an [`SpiPixelDisplay`] was last sent, the latest frame that
/// repainted anything.
#[derive(Debug, Default, Clone, PartialEq, Component, Reflect)]
#[reflect(Component)]
pub struct PixelDisplayFlush(pub Vec<IRect>);

/// The ST7789 behind its SPI interface.
type St7789Display = mipidsi::Display<
	SpiInterface<
		'static,
		ExclusiveDevice<Spi<'static, Blocking>, Output<'static>, Delay>,
		Output<'static>,
	>,
	ST7789,
	Output<'static>,
>;

/// A brought up display. A non-send resource entry, as its SPI driver is
/// `!Send`.
struct PixelDisplayDriver {
	display: St7789Display,
	/// Held so the backlight stays driven.
	_backlight: Option<Output<'static>>,
}

/// The [`SpiPixelDisplay`] drivers, by entity.
#[derive(Default)]
pub struct PixelDisplayDrivers(HashMap<Entity, PixelDisplayDriver>);

/// Brings up each [`SpiPixelDisplay`] added: claims its bus and pins, resets and
/// initializes the controller, clears it and lights its backlight.
///
/// Exclusive, since the drivers are non-send. A board orders it after
/// whatever powers its display.
pub fn attach_pixel_displays(world: &mut World) -> Result {
	let added = world
		.query_filtered::<(Entity, &SpiPixelDisplay), Added<SpiPixelDisplay>>()
		.iter(world)
		.map(|(entity, config)| (entity, config.clone()))
		.collect::<Vec<_>>();
	for (entity, config) in added {
		let driver = bring_up(&config)?;
		info!(
			"display: {:?} {}x{} up",
			config.model, config.size.x, config.size.y
		);
		world
			.get_non_send_mut::<PixelDisplayDrivers>()
			.ok_or_else(|| bevyhow!("add `SurfacePlugin` for its displays"))?
			.0
			.insert(entity, driver);
	}
	Ok(())
}

fn bring_up(config: &SpiPixelDisplay) -> Result<PixelDisplayDriver> {
	let pins = config.pins;
	let spi = Spi::new(
		Hardware::bus::<SPI2<'static>>()?,
		esp_hal::spi::master::Config::default()
			.with_frequency(Rate::from_hz(config.frequency_hz))
			.with_mode(Mode::_0),
	)?
	.with_sck(Hardware::pin(pins.sck)?)
	.with_mosi(Hardware::pin(pins.mosi)?);
	let output = |pin: u8, level: Level| -> Result<Output<'static>> {
		Ok(Output::new(
			Hardware::pin(pin)?,
			level,
			OutputConfig::default(),
		))
	};
	let device =
		ExclusiveDevice::new(spi, output(pins.cs, Level::High)?, Delay::new())
			.map_err(|err| bevyhow!("spi device: {err:?}"))?;
	// the interface's command buffer lives as long as the display, one per
	// display brought up
	let buffer = Box::leak(alloc::vec![0u8; 512].into_boxed_slice());
	let interface =
		SpiInterface::new(device, output(pins.dc, Level::Low)?, buffer);
	let inversion = match config.inverted {
		true => ColorInversion::Inverted,
		false => ColorInversion::Normal,
	};
	let mut controller = match config.model {
		PixelDisplayModel::St7789 => mipidsi::Builder::new(ST7789, interface)
			.display_size(config.size.x as u16, config.size.y as u16)
			.display_offset(config.offset.x as u16, config.offset.y as u16)
			.invert_colors(inversion)
			.reset_pin(output(pins.reset, Level::High)?)
			.init(&mut Delay::new())
			.map_err(|err| bevyhow!("display init: {err:?}"))?,
	};
	// black until the surface's first frame
	let black = core::iter::repeat_n(
		Rgb565::from(RawU16::new(0)),
		(config.size.x * config.size.y) as usize,
	);
	controller
		.set_pixels(
			0,
			0,
			config.size.x as u16 - 1,
			config.size.y as u16 - 1,
			black,
		)
		.map_err(|err| bevyhow!("display clear: {err:?}"))?;
	let backlight = pins
		.backlight
		.map(|pin| output(pin, Level::High))
		.transpose()?;
	Ok(PixelDisplayDriver {
		display: controller,
		_backlight: backlight,
	})
}

/// Sends each damaged rectangle of every [`SpiPixelDisplay`]'s [`PixelBuffer`],
/// recording them as its [`PixelDisplayFlush`].
pub fn flush_pixel_displays(
	mut drivers: NonSendMut<PixelDisplayDrivers>,
	mut displays: Query<
		(Entity, &mut PixelBuffer, &mut PixelDisplayFlush),
		With<SpiPixelDisplay>,
	>,
) -> Result {
	for (entity, mut buffer, mut flush) in displays.iter_mut() {
		let Some(driver) = drivers.0.get_mut(&entity) else {
			continue;
		};
		let damage = buffer.take_damage();
		if damage.is_empty() {
			continue;
		}
		if buffer.format() != PixelFormat::Rgb565 {
			bevybail!(
				"a display shows rgb565, its surface is {:?}",
				buffer.format()
			);
		}
		for rect in &damage {
			send(&mut driver.display, &buffer, *rect)?;
		}
		flush.0 = damage;
	}
	Ok(())
}

/// Sends the pixels of `rect`, clipped to the surface, row by row.
fn send(
	display: &mut St7789Display,
	buffer: &PixelBuffer,
	rect: IRect,
) -> Result {
	let size = buffer.size().as_ivec2();
	let rect = rect.intersect(IRect::from_corners(IVec2::ZERO, size));
	if rect.is_empty() {
		return Ok(());
	}
	let bytes = buffer.bytes();
	let width = size.x as usize;
	let colors = (rect.min.y..rect.max.y).flat_map(|row| {
		(rect.min.x..rect.max.x).map(move |column| {
			let index = (row as usize * width + column as usize) * 2;
			Rgb565::from(RawU16::new(u16::from_be_bytes([
				bytes[index],
				bytes[index + 1],
			])))
		})
	});
	display
		.set_pixels(
			rect.min.x as u16,
			rect.min.y as u16,
			rect.max.x as u16 - 1,
			rect.max.y as u16 - 1,
			colors,
		)
		.map_err(|err| bevyhow!("display send: {err:?}"))
}
