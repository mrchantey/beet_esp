//! The chip's pins and buses, each claimed once by the part a board wires to
//! it.
use beet::prelude::*;
use core::cell::Cell;
use critical_section::Mutex;
use esp_hal::gpio::AnyPin;

/// The chip's pins and buses a board wires to its parts, handed out once each
/// to whichever driver claims it, so a board is declared by the numbers it
/// names, never by a feature hardcoding a pin.
///
/// Process wide, as the silicon is: [`Esp32Plugin`](crate::esp32_plugin::Esp32Plugin)
/// keeps what the runtime itself needs (its timer, flash and radio) and every
/// other pin and bus waits here, so any world, a test's included, claims what
/// its parts name. A second claim of the same pin or bus is refused.
pub struct Hardware;

/// A bit per pin claimed.
static CLAIMED_PINS: Mutex<Cell<u64>> = Mutex::new(Cell::new(0));
/// A bit per [`Bus::INDEX`] claimed.
static CLAIMED_BUSES: Mutex<Cell<u64>> = Mutex::new(Cell::new(0));

impl Hardware {
	/// The pins the chip keeps for itself: 19 and 20 its USB-Serial-JTAG, the
	/// probe's link, and 26 to 37 the flash and octal PSRAM.
	pub const RESERVED: &'static [u8] =
		&[19, 20, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37];

	/// Claims pin `number`.
	///
	/// ## Errors
	///
	/// Errors when the chip has no such pin, keeps it ([`Self::RESERVED`]),
	/// or it is already claimed.
	pub fn pin(number: u8) -> Result<AnyPin<'static>> {
		if number > 48 || (22..=25).contains(&number) {
			bevybail!("the ESP32-S3 has no GPIO{number}");
		}
		if Self::RESERVED.contains(&number) {
			bevybail!(
				"GPIO{number} is the chip's own, its flash, PSRAM or USB"
			);
		}
		claim_bit(&CLAIMED_PINS, number as u32, || {
			bevyhow!("GPIO{number} is already claimed")
		})?;
		// SAFETY: the bit above hands each pin out once, and nothing else
		// takes a GPIO: `Esp32Plugin` drops the chip's own pin handles.
		Ok(unsafe { AnyPin::steal(number) })
	}

	/// Claims the bus `T`.
	///
	/// ## Errors
	///
	/// Errors when `T` is already claimed.
	pub fn bus<T: Bus>() -> Result<T> {
		claim_bit(&CLAIMED_BUSES, T::INDEX, || {
			bevyhow!("{} is already claimed", T::NAME)
		})?;
		// SAFETY: as for pins, the bit hands each bus out once.
		Ok(unsafe { T::claim_unchecked() })
	}
}

/// A peripheral [`Hardware`] hands out whole, ie an I2C controller or the
/// RMT.
pub trait Bus: Sized {
	/// The bus' bit among the claimed buses.
	const INDEX: u32;
	/// The bus' name, as a refusal names it.
	const NAME: &'static str;
	/// The bus, unchecked.
	///
	/// ## Safety
	///
	/// Only [`Hardware::bus`] calls it, once per bus.
	unsafe fn claim_unchecked() -> Self;
}

/// Sets `bit` of `claimed`, refusing with `refusal` when already set.
fn claim_bit(
	claimed: &Mutex<Cell<u64>>,
	bit: u32,
	refusal: impl FnOnce() -> BevyError,
) -> Result {
	critical_section::with(|cs| {
		let cell = claimed.borrow(cs);
		match cell.get() & 1 << bit {
			0 => {
				cell.set(cell.get() | 1 << bit);
				Ok(())
			}
			_ => Err(refusal()),
		}
	})
}

macro_rules! buses {
	($($index:literal $bus:ident),* $(,)?) => {
		$(
			impl Bus for esp_hal::peripherals::$bus<'static> {
				const INDEX: u32 = $index;
				const NAME: &'static str = stringify!($bus);
				unsafe fn claim_unchecked() -> Self { unsafe { Self::steal() } }
			}
		)*
	};
}

buses!(
	0 I2C0,
	1 I2C1,
	2 SPI2,
	3 SPI3,
	4 RMT,
	5 UART1,
	6 UART2,
	7 USB_DEVICE,
	8 LEDC,
);
