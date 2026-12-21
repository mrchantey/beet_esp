//! The M5Stack StickS3 brought up for the probes beside it: its power chip,
//! panel, backlight and buttons, each claimed straight from its pin.
//!
//! [`StickS3Plugin`] powers the panel's rail through the M5PM1 power chip,
//! initializes the ST7789 and spawns a [`StickButton`] entity per GPIO button
//! and one for the power chip's [`PowerButton`], logging every edge by name
//! and every change of [`PowerSources`]. The [`EventLog`] is logged again
//! every few seconds, so a probe attached late still reads what happened.
//!
//! The pins are hardcoded here: [`Esp32Plugin`] hands out no peripheral this
//! board uses under `--no-default-features --features device`, so each is
//! stolen once at startup.

use beet::prelude::*;
use beet_esp::esp_hal;
use embedded_graphics::mono_font::MonoTextStyle;
use embedded_graphics::mono_font::ascii::FONT_10X20;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::PrimitiveStyle;
use embedded_graphics::primitives::Rectangle;
use embedded_graphics::text::Alignment;
use embedded_graphics::text::Text;
use embedded_hal_bus::spi::ExclusiveDevice;
use esp_hal::Blocking;
use esp_hal::delay::Delay;
use esp_hal::gpio::Input;
use esp_hal::gpio::InputConfig;
use esp_hal::gpio::Level;
use esp_hal::gpio::Output;
use esp_hal::gpio::OutputConfig;
use esp_hal::gpio::Pull;
use esp_hal::i2c::master::I2c;
use esp_hal::spi::Mode;
use esp_hal::spi::master::Spi;
use esp_hal::time::Rate;
use mipidsi::interface::SpiInterface;
use mipidsi::models::ST7789;
use mipidsi::options::ColorInversion;
use static_cell::StaticCell;

/// The panel's visible width in pixels, portrait.
pub const WIDTH: u16 = 135;
/// The panel's visible height in pixels, portrait.
pub const HEIGHT: u16 = 240;

/// Brings the StickS3 up at [`Startup`] and reads its buttons each [`Update`].
/// Add after [`Esp32Plugin`].
pub struct StickS3Plugin;

impl Plugin for StickS3Plugin {
	fn build(&self, app: &mut App) {
		app.init_resource::<EventLog>()
			.add_systems(Startup, bring_up_stick)
			.add_systems(
				Update,
				(read_buttons, read_power_button, read_power_sources, repeat_log),
			);
	}
}

/// A push button on a GPIO, read active low.
#[derive(Debug, Component)]
pub struct StickButton {
	/// The name its edges are logged under.
	pub name: &'static str,
	/// Whether the button was down at the last read.
	pub pressed: bool,
}

/// The power button, its state read from the M5PM1's `BTN_STATUS` and its
/// clicks from `IRQ_STATUS3`.
#[derive(Debug, Default, Component)]
pub struct PowerButton {
	/// Whether the button was down at the last read.
	pub pressed: bool,
}

/// The rails the M5PM1 sees powered, as its `PWR_SRC` bitmap reads. More
/// than one may be present at once, ie USB with the battery behind it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Component)]
pub struct PowerSources {
	/// 5VIN, the USB port.
	pub usb: bool,
	/// 5VINOUT, the bidirectional port, never set while its boost is on.
	pub port: bool,
	/// The VBAT node, the battery's rail rather than its physical presence.
	pub battery: bool,
}

/// Every button edge and power change since boot, in order.
#[derive(Debug, Default, Resource)]
pub struct EventLog {
	/// Each event as logged.
	pub events: Vec<String>,
	/// Frames since the log was last repeated.
	frames: u32,
}

impl EventLog {
	/// Logs `event` and keeps it.
	pub fn push(&mut self, event: String) {
		info!("{event}");
		self.events.push(event);
	}
}

/// The board's drivers, a non-send resource since each esp-hal driver is
/// `!Send`. Inserted by [`bring_up_stick`].
pub struct StickHardware {
	/// The power chip.
	pub pm1: Pm1,
	/// The ST7789 panel.
	pub panel: StickPanel,
	/// The backlight, held so its pin stays driven high.
	_backlight: Output<'static>,
	buttons: Vec<(Entity, Input<'static>)>,
}

/// The ST7789 behind its SPI interface.
pub type StickPanel = mipidsi::Display<
	SpiInterface<
		'static,
		ExclusiveDevice<Spi<'static, Blocking>, Output<'static>, Delay>,
		Output<'static>,
	>,
	ST7789,
	Output<'static>,
>;

/// The M5PM1 power chip on the internal I2C bus.
pub struct Pm1 {
	i2c: I2c<'static, Blocking>,
}

impl Pm1 {
	/// The chip's I2C address.
	pub const ADDRESS: u8 = 0x6E;
	/// The device id register, followed by the model, hardware and firmware
	/// revisions.
	pub const DEVICE_ID: u8 = 0x00;
	/// The power source in bits 0 to 2: 0 USB, 1 the port, 2 the battery.
	pub const PWR_SRC: u8 = 0x04;
	/// Disables the chip's I2C idle sleep when written `0x00`.
	pub const I2C_CFG: u8 = 0x09;
	/// A bit per pin, set for output.
	pub const GPIO_MODE: u8 = 0x10;
	/// A bit per pin, the output level.
	pub const GPIO_OUT: u8 = 0x11;
	/// A bit per pin, set for open drain.
	pub const GPIO_DRV: u8 = 0x13;
	/// Two bits per pin for pins 0 to 3, `00` selecting plain GPIO.
	pub const GPIO_FUNC0: u8 = 0x16;
	/// The battery voltage in millivolts, low byte first.
	pub const VBAT_L: u8 = 0x22;
	/// The button interrupts: bit 0 a click, bit 1 a wake, bit 2 a double
	/// click.
	pub const IRQ_STATUS3: u8 = 0x42;
	/// Bit 0 the power button's live state, bit 7 set by any press until read.
	pub const BTN_STATUS: u8 = 0x48;
	/// Bit 0 disables the power button's single click reset, bit 7 locks out
	/// download mode and is never set here.
	pub const BTN_CFG_1: u8 = 0x49;
	/// Bit 0 disables the power button's double click shutdown.
	pub const BTN_CFG_2: u8 = 0x4A;
	/// The rail the panel sits on.
	pub const DISPLAY_RAIL_PIN: u8 = 2;

	/// Reads a register, retrying while the chip wakes from idle sleep.
	pub fn read8(&mut self, reg: u8) -> Result<u8> {
		let mut buf = [0u8];
		let mut attempts = 0;
		loop {
			match self.i2c.write_read(Self::ADDRESS, &[reg], &mut buf) {
				Ok(()) => return buf[0].xok(),
				Err(_) if attempts < 10 => {
					attempts += 1;
					Delay::new().delay_millis(20);
				}
				Err(err) => bevybail!("pm1 read {reg:#04x}: {err:?}"),
			}
		}
	}

	/// Writes a register.
	pub fn write8(&mut self, reg: u8, value: u8) -> Result {
		self.i2c
			.write(Self::ADDRESS, &[reg, value])
			.map_err(|err| bevyhow!("pm1 write {reg:#04x}: {err:?}"))
	}

	fn update8(&mut self, reg: u8, func: impl FnOnce(u8) -> u8) -> Result {
		let value = self.read8(reg)?;
		self.write8(reg, func(value))
	}

	/// Raises the panel's rail as M5GFX does: idle sleep off, then the rail's
	/// pin a push-pull GPIO output held high.
	pub fn power_on_display(&mut self) -> Result {
		let pin = Self::DISPLAY_RAIL_PIN;
		self.write8(Self::I2C_CFG, 0x00)?;
		self.update8(Self::GPIO_FUNC0, |value| value & !(0b11 << (pin * 2)))?;
		self.update8(Self::GPIO_MODE, |value| value | 1 << pin)?;
		self.update8(Self::GPIO_DRV, |value| value & !(1 << pin))?;
		self.update8(Self::GPIO_OUT, |value| value | 1 << pin)
	}

	/// Turns the power button's click reset and double click shutdown off, so
	/// its clicks reach the firmware as input.
	pub fn power_button_as_input(&mut self) -> Result {
		self.update8(Self::BTN_CFG_1, |value| value & 0b0111_1111 | 1)?;
		self.update8(Self::BTN_CFG_2, |value| value | 1)
	}

	/// The powered rails, as `PWR_SRC` reads.
	pub fn power_sources(&mut self) -> Result<PowerSources> {
		let bits = self.read8(Self::PWR_SRC)?;
		PowerSources {
			usb: bits & 0b001 != 0,
			port: bits & 0b010 != 0,
			battery: bits & 0b100 != 0,
		}
		.xok()
	}

	/// The battery voltage in millivolts.
	pub fn battery_millivolts(&mut self) -> Result<u16> {
		let low = self.read8(Self::VBAT_L)?;
		let high = self.read8(Self::VBAT_L + 1)?;
		u16::from_le_bytes([low, high]).xok()
	}

	/// The pending button interrupts, cleared once read.
	pub fn take_button_irq(&mut self) -> Result<u8> {
		let pending = self.read8(Self::IRQ_STATUS3)? & 0b0000_0111;
		if pending != 0 {
			self.write8(Self::IRQ_STATUS3, !pending & 0b0000_0111)?;
		}
		pending.xok()
	}
}

/// Claims the board's pins, powers the panel and spawns the buttons.
fn bring_up_stick(world: &mut World) -> Result {
	// SAFETY: under `--no-default-features --features device`, `Esp32Plugin`
	// hands out none of these, and each is stolen exactly once.
	let (i2c0, spi2, sda, scl, mosi, sck, cs, dc, rst, backlight, g11, g12) = unsafe {
		use esp_hal::peripherals::*;
		(
			I2C0::steal(),
			SPI2::steal(),
			GPIO47::steal(),
			GPIO48::steal(),
			GPIO39::steal(),
			GPIO40::steal(),
			GPIO41::steal(),
			GPIO45::steal(),
			GPIO21::steal(),
			GPIO38::steal(),
			GPIO11::steal(),
			GPIO12::steal(),
		)
	};

	// the power chip first, since the panel has no power without it
	let i2c = I2c::new(
		i2c0,
		esp_hal::i2c::master::Config::default()
			.with_frequency(Rate::from_khz(100)),
	)?
	.with_sda(sda)
	.with_scl(scl);
	let mut pm1 = Pm1 { i2c };
	let ids = [0, 1, 2, 3]
		.map(|offset| pm1.read8(Pm1::DEVICE_ID + offset).unwrap_or(0xff));
	info!(
		"pm1: device id {:#04x}, model {:#04x}, hardware {:#04x}, firmware {:#04x}",
		ids[0], ids[1], ids[2], ids[3]
	);
	pm1.power_on_display()?;
	pm1.power_button_as_input()?;
	info!(
		"pm1: display rail raised, gpio out {:#010b}",
		pm1.read8(Pm1::GPIO_OUT)?
	);
	// a click latched before boot is not a press
	pm1.take_button_irq()?;

	// the panel
	let spi = Spi::new(
		spi2,
		esp_hal::spi::master::Config::default()
			.with_frequency(Rate::from_mhz(40))
			.with_mode(Mode::_0),
	)?
	.with_sck(sck)
	.with_mosi(mosi);
	let cs = Output::new(cs, Level::High, OutputConfig::default());
	let device = ExclusiveDevice::new(spi, cs, Delay::new())
		.map_err(|err| bevyhow!("spi device: {err:?}"))?;
	static BUFFER: StaticCell<[u8; 512]> = StaticCell::new();
	let interface = SpiInterface::new(
		device,
		Output::new(dc, Level::Low, OutputConfig::default()),
		BUFFER.init([0; 512]),
	);
	let mut panel = mipidsi::Builder::new(ST7789, interface)
		.display_size(WIDTH, HEIGHT)
		.display_offset(52, 40)
		.invert_colors(ColorInversion::Inverted)
		.reset_pin(Output::new(rst, Level::High, OutputConfig::default()))
		.init(&mut Delay::new())
		.map_err(|err| bevyhow!("panel init: {err:?}"))?;
	panel
		.clear(Rgb565::BLACK)
		.map_err(|err| bevyhow!("panel clear: {err:?}"))?;
	let backlight =
		Output::new(backlight, Level::High, OutputConfig::default());
	info!("panel: st7789 {WIDTH}x{HEIGHT} up");

	// the buttons, named by pin until the board says which is which
	let input = InputConfig::default().with_pull(Pull::Up);
	let buttons = [("G11", Input::new(g11, input)), ("G12", Input::new(g12, input))]
		.into_iter()
		.map(|(name, pin)| {
			let entity = world
				.spawn(StickButton {
					name,
					pressed: pin.is_low(),
				})
				.id();
			(entity, pin)
		})
		.collect();
	world.spawn((Name::new("power"), PowerButton::default()));
	let source = pm1.power_sources()?;
	let millivolts = pm1.battery_millivolts()?;
	world.resource_mut::<EventLog>().push(alloc::format!(
		"power {source:?}, battery {millivolts} mV"
	));
	world.spawn(source);

	world.insert_non_send(StickHardware {
		pm1,
		panel,
		_backlight: backlight,
		buttons,
	});
	Ok(())
}

/// Reads each [`StickButton`]'s pin, logging and drawing every edge.
fn read_buttons(
	mut hardware: NonSendMut<StickHardware>,
	mut log: ResMut<EventLog>,
	mut buttons: Query<&mut StickButton>,
) -> Result {
	let hardware = &mut *hardware;
	for (entity, pin) in hardware.buttons.iter() {
		let mut button = buttons.get_mut(*entity)?;
		let pressed = pin.is_low();
		if pressed != button.pressed {
			button.pressed = pressed;
			let edge = if pressed { "down" } else { "up" };
			log.push(alloc::format!("button {} {edge}", button.name));
			show_status(&mut hardware.panel, button.name, edge)?;
		}
	}
	Ok(())
}

/// Reads the power button's state and clicks from the M5PM1.
fn read_power_button(
	mut hardware: NonSendMut<StickHardware>,
	mut log: ResMut<EventLog>,
	mut power: Query<&mut PowerButton>,
) -> Result {
	let hardware = &mut *hardware;
	let pressed = hardware.pm1.read8(Pm1::BTN_STATUS)? & 1 == 1;
	let clicks = hardware.pm1.take_button_irq()?;
	for mut button in power.iter_mut() {
		if pressed != button.pressed {
			button.pressed = pressed;
			let edge = if pressed { "down" } else { "up" };
			log.push(alloc::format!("button power {edge}"));
			show_status(&mut hardware.panel, "power", edge)?;
		}
		if clicks & 0b001 != 0 {
			log.push("button power click".into());
		}
		if clicks & 0b100 != 0 {
			log.push("button power double click".into());
		}
	}
	Ok(())
}

/// Logs each change of the [`PowerSources`], with the battery's voltage.
fn read_power_sources(
	mut hardware: NonSendMut<StickHardware>,
	mut log: ResMut<EventLog>,
	mut sources: Query<&mut PowerSources>,
) -> Result {
	let source = hardware.pm1.power_sources()?;
	for mut current in sources.iter_mut() {
		if *current != source {
			*current = source;
			let millivolts = hardware.pm1.battery_millivolts()?;
			log.push(alloc::format!(
				"power {source:?}, battery {millivolts} mV"
			));
		}
	}
	Ok(())
}

/// Logs the whole [`EventLog`] every 250 frames, about five seconds.
fn repeat_log(mut log: ResMut<EventLog>) {
	log.frames += 1;
	if log.frames < 250 {
		return;
	}
	log.frames = 0;
	info!("events since boot: {}", log.events.len());
	for (index, event) in log.events.iter().enumerate() {
		info!("  {index}: {event}");
	}
}

/// Draws the last button event below `hello world`.
pub fn show_status(panel: &mut StickPanel, name: &str, edge: &str) -> Result {
	let style = MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE);
	let center = WIDTH as i32 / 2;
	Rectangle::new(Point::new(0, 150), Size::new(WIDTH as u32, 60))
		.into_styled(PrimitiveStyle::with_fill(Rgb565::BLACK))
		.draw(panel)
		.map_err(|err| bevyhow!("{err:?}"))?;
	Text::with_alignment(name, Point::new(center, 170), style, Alignment::Center)
		.draw(panel)
		.map_err(|err| bevyhow!("{err:?}"))?;
	Text::with_alignment(edge, Point::new(center, 195), style, Alignment::Center)
		.draw(panel)
		.map_err(|err| bevyhow!("{err:?}"))?;
	Ok(())
}
