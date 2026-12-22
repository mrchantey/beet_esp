//! Entity-based LED backends. [`LedColor`] is the one universal component every
//! backend reads; a per-entity marker selects the *write path*:
//!
//! - [`Ws2812Led`] — an addressable LED over RMT (this module).
//! - [`AlvikLed`](crate::alvik::AlvikLed) — an Alvik UI LED over UART, written
//!   by the `alvik` module (it aggregates several LEDs into one wire byte).
//!
//! The pure components ([`LedColor`], [`HueFade`], the [`Ws2812Led`] marker)
//! compile on the host so scenes carry them, `<Ws2812Led {HueFade}/>`, and
//! [`HueFade`] fades any [`LedColor`], whichever backend writes it. The RMT
//! driver lives in the [`device`] submodule, re-exported only under the
//! `device` feature.
//!
//! [`LedPlugin`] registers the components and the fade, and on a device claims
//! the on-board LED's driver when a [`Ws2812Led`] is added; it spawns no LED
//! entity, a scene does.

use beet::prelude::*;

/// Backend marker: this LED entity is an addressable WS2812 driven over RMT,
/// the on-board LED on the pin its board declares
/// ([`TargetBoard::LED`](crate::board::TargetBoard)), whose driver is claimed
/// as the marker is added.
/// [`flush_ws2812`](device::flush_ws2812) writes its [`LedColor`] to hardware.
#[derive(Debug, Component, Clone, Copy, Default, Reflect)]
#[reflect(Component, Default)]
#[require(LedColor)]
pub struct Ws2812Led;

/// The color an LED entity should currently show. App systems write it; the
/// backend flush system reads it and pushes it to the hardware.
#[derive(Debug, Component, Clone, Copy, Reflect)]
#[reflect(Component, Default)]
pub struct LedColor(pub Color);

impl Default for LedColor {
	fn default() -> Self { Self(Color::BLACK) }
}

/// Cycles an entity's [`LedColor`] through the hue wheel, whichever backend
/// shows it: [`cycle_hue`] advances it each update.
#[derive(Debug, Component, Clone, Copy, PartialEq, Reflect)]
#[reflect(Component, Default)]
#[require(LedColor)]
pub struct HueFade {
	/// Current hue in degrees, 0..360.
	pub hue: f32,
	/// Degrees of hue advanced per update.
	pub step: f32,
}

impl Default for HueFade {
	fn default() -> Self {
		Self {
			hue: 0.0,
			step: 1.5,
		}
	}
}

/// Registers the LED components and the fade on every build, and on a device
/// the WS2812 backend: the claim of the on-board LED's peripherals as the
/// first live [`Ws2812Led`] is added ([`OnboardLed`]), and the per-frame
/// [`flush_ws2812`] write. Spawns no entity, a scene does.
#[derive(Default)]
pub struct LedPlugin;

impl Plugin for LedPlugin {
	fn build(&self, app: &mut App) {
		app.register_type::<LedColor>()
			.register_type::<HueFade>()
			.register_type::<Ws2812Led>()
			.add_systems(Update, cycle_hue);
		#[cfg(feature = "device")]
		app.add_systems(Update, device::flush_ws2812.after(cycle_hue))
			.add_observer(device::claim_ws2812_driver)
			.add_observer(device::release_ws2812_driver);
	}
}

/// Advances every [`HueFade`] and writes the resulting color to its [`LedColor`].
pub fn cycle_hue(mut query: Query<(&mut HueFade, &mut LedColor)>) {
	for (mut fade, mut color) in &mut query {
		fade.hue = (fade.hue + fade.step) % 360.0;
		color.0 = Color::hsl(fade.hue, 1.0, 0.5);
	}
}

#[cfg(feature = "device")]
pub use device::*;

/// The WS2812 RMT driver and its systems — everything that needs the esp-hal
/// hardware stack, gated behind `device` so the pure components above still
/// compile for the host.
#[cfg(feature = "device")]
mod device {
	use super::LedColor;
	use super::Ws2812Led;
	use beet::prelude::*;
	use esp_hal::Blocking;
	use esp_hal::gpio::Level;
	use esp_hal::gpio::interconnect::PeripheralOutput;
	use esp_hal::peripherals::RMT;
	use esp_hal::rmt::Channel;
	use esp_hal::rmt::PulseCode;
	use esp_hal::rmt::Rmt;
	use esp_hal::rmt::Tx;
	use esp_hal::rmt::TxChannelConfig;
	use esp_hal::rmt::TxChannelCreator;
	use esp_hal::time::Rate;

	/// The on-board LED's driver, claimed by the first [`Ws2812Led`] and kept
	/// for every one after, since a scene's LED comes and goes with the scene.
	/// A non-send resource because RMT channels are `!Send`; its [`Ws2812`]
	/// drop resets the peripheral.
	pub struct OnboardLed(pub Ws2812);

	/// Claim the on-board LED's peripherals, the RMT and the pin its board
	/// declares, from [`Hardware`](crate::board::Hardware) as the first
	/// [`Ws2812Led`] outside an [`Inert`] tree is added.
	pub(super) fn claim_ws2812_driver(
		ev: On<Add<Ws2812Led>>,
		mut commands: Commands,
	) {
		let entity = ev.entity;
		commands.queue(move |world: &mut World| -> Result {
			// an inert tree, ie a load check, renders without driving hardware,
			// asked once the command applies so the tree is whole
			if Inert::holds(world, entity)
				|| world.contains_non_send::<OnboardLed>()
			{
				return Ok(());
			}
			let Some(pin) = crate::board::TargetBoard::LED else {
				bevybail!("this board declares no on-board LED");
			};
			let rmt = crate::board::Hardware::bus::<RMT<'static>>()?;
			let pin = crate::board::Hardware::pin(pin)?;
			world.insert_non_send(OnboardLed(Ws2812::new(rmt, pin)));
			Ok(())
		});
	}

	/// Turn the on-board LED off as a [`Ws2812Led`] goes, keeping the driver for
	/// the next.
	pub(super) fn release_ws2812_driver(
		_ev: On<Remove<Ws2812Led>>,
		led: Option<NonSendMut<OnboardLed>>,
	) {
		if let Some(mut led) = led {
			led.0.write(Color::BLACK);
		}
	}

	/// Writes a changed [`Ws2812Led`]'s [`LedColor`] to the on-board LED.
	pub(super) fn flush_ws2812(
		led: Option<NonSendMut<OnboardLed>>,
		query: Populated<&LedColor, (With<Ws2812Led>, Changed<LedColor>)>,
	) {
		let Some(mut led) = led else {
			return;
		};
		for color in &query {
			led.0.write(color.0);
		}
	}

	// WS2812 bit timing in RMT ticks. The RMT clock is 80 MHz with divider 1, so
	// one tick is 12.5 ns. Each bit is a high pulse then a low pulse; the ratio
	// distinguishes 0 from 1. The period is ~1.25 us (800 kHz).
	const T0H: u16 = 32; // 0.40 us high for a '0'
	const T0L: u16 = 68; // 0.85 us low
	const T1H: u16 = 68; // 0.85 us high for a '1'
	const T1L: u16 = 32; // 0.40 us low

	/// Number of RMT pulse codes for one WS2812 pixel: 24 data bits + end marker.
	pub const PIXEL_CODES: usize = 24 + 1;

	/// A single WS2812 pixel packed in wire order (green, red, blue), 8 bits per
	/// channel — the "microcontroller value" a [`Color`] becomes on the wire.
	#[derive(Clone, Copy, Default, PartialEq, Eq, Deref, DerefMut)]
	pub struct Grb(pub u32);

	impl Grb {
		/// Convert a Bevy [`Color`] to a WS2812 pixel, scaling each channel by
		/// `brightness` (0..=255) since the bare LED is blinding at full scale.
		pub fn from_color(color: Color, brightness: u8) -> Self {
			let srgb = color.to_srgba_u8();
			let scale = |v: u8| (v as u16 * brightness as u16 / 255) as u32;
			Self(
				(scale(srgb.green) << 16)
					| (scale(srgb.red) << 8)
					| scale(srgb.blue),
			)
		}

		/// Encode this pixel into RMT pulse codes (MSB first, WS2812 expects it).
		pub fn encode(self, buf: &mut [PulseCode; PIXEL_CODES]) {
			let zero = PulseCode::new(Level::High, T0H, Level::Low, T0L);
			let one = PulseCode::new(Level::High, T1H, Level::Low, T1L);
			for (i, slot) in buf.iter_mut().take(24).enumerate() {
				*slot = if (self.0 >> (23 - i)) & 1 == 1 {
					one
				} else {
					zero
				};
			}
			buf[24] = PulseCode::end_marker();
		}
	}

	impl From<Color> for Grb {
		fn from(color: Color) -> Self { Self::from_color(color, 255) }
	}

	#[cfg(test)]
	mod test {
		use super::*;

		#[beet::test]
		fn grb_packs_in_wire_order() {
			// WS2812 wire order is green, red, blue: `g << 16 | r << 8 | b`.
			Grb::from_color(Color::srgb(1.0, 0.0, 0.0), 255)
				.0
				.xpect_eq(0x00_FF_00);
			Grb::from_color(Color::srgb(0.0, 1.0, 0.0), 255)
				.0
				.xpect_eq(0xFF_00_00);
			Grb::from_color(Color::srgb(0.0, 0.0, 1.0), 255)
				.0
				.xpect_eq(0x00_00_FF);
		}

		#[beet::test]
		fn grb_scales_by_brightness() {
			// Half brightness halves every channel (255 * 128 / 255 == 128).
			Grb::from_color(Color::srgb(1.0, 1.0, 1.0), 128)
				.0
				.xpect_eq(0x80_80_80);
		}
	}

	/// An on-board addressable LED (WS2812 / SK68xx) driven over RMT.
	///
	/// Hides the RMT channel configuration and WS2812 bit-timing so callers just
	/// hand it a [`Color`]. The transmit is blocking — one pixel is ~30 us, far
	/// shorter than a schedule frame — so the write happens inline in a system, no
	/// async bridge needed. The channel is parked in an `Option` so each
	/// transmit can consume and return it.
	pub struct Ws2812 {
		channel: Option<Channel<'static, Blocking, Tx>>,
		buf: [PulseCode; PIXEL_CODES],
		brightness: u8,
	}

	impl Ws2812 {
		/// Configure RMT channel 0 to drive a WS2812 on `pin` (e.g. `GPIO48` on
		/// the official DevKitC-1). Brightness defaults to a non-blinding 24/255.
		pub fn new(
			rmt: RMT<'static>,
			pin: impl PeripheralOutput<'static>,
		) -> Self {
			let rmt = Rmt::new(rmt, Rate::from_mhz(80))
				.expect("failed to initialise RMT");
			let channel = rmt
				.channel0
				.configure_tx(
					&TxChannelConfig::default()
						.with_clk_divider(1)
						.with_idle_output(true)
						.with_idle_output_level(Level::Low)
						.with_carrier_modulation(false),
				)
				.expect("failed to configure RMT TX channel")
				.with_pin(pin);
			Self {
				channel: Some(channel),
				buf: [PulseCode::end_marker(); PIXEL_CODES],
				brightness: 24,
			}
		}

		/// Overall brightness cap, 0..=255.
		pub fn with_brightness(mut self, brightness: u8) -> Self {
			self.brightness = brightness;
			self
		}

		/// Encode and transmit a single pixel of the given color, blocking until
		/// the transmission completes (and parking the channel back for next time).
		pub fn write(&mut self, color: Color) {
			Grb::from_color(color, self.brightness).encode(&mut self.buf);
			let channel =
				self.channel.take().expect("channel parked between writes");
			self.channel = Some(match channel.transmit(&self.buf) {
				Ok(transaction) => match transaction.wait() {
					Ok(channel) => channel,
					Err((e, channel)) => {
						error!("RMT transmit failed: {e:?}");
						channel
					}
				},
				Err((e, channel)) => {
					error!("RMT transmit start failed: {e:?}");
					channel
				}
			});
		}
	}
}
