//! An I2C bus several chips share, each chip a child of its bus.
use super::Hardware;
use alloc::boxed::Box;
use beet::prelude::*;
use core::cell::RefCell;
use critical_section::Mutex;
use esp_hal::Blocking;
use esp_hal::delay::Delay;
use esp_hal::i2c::master::Config;
use esp_hal::i2c::master::I2c;
use esp_hal::peripherals::I2C0;
use esp_hal::time::Rate;

/// The I2C0 bus, as a board declares it, its chips' entities its children.
/// The first chip brought up claims it, each reaching its bus by [`I2cBuses`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
#[require(ClaimedI2cBus)]
pub struct I2cBus {
	/// The data pin.
	pub sda: u8,
	/// The clock pin.
	pub scl: u8,
	/// The bus clock, in hertz.
	pub frequency_hz: u32,
}

impl I2cBus {
	/// Claims the bus and its pins.
	fn claim(self) -> Result<I2cDriver> {
		let i2c = I2c::new(
			Hardware::bus::<I2C0<'static>>()?,
			Config::default().with_frequency(Rate::from_hz(self.frequency_hz)),
		)?
		.with_sda(Hardware::pin(self.sda)?)
		.with_scl(Hardware::pin(self.scl)?);
		let shared = Box::leak(Box::new(Mutex::new(RefCell::new(i2c))));
		I2cDriver(shared).xok()
	}
}

/// The driver of an [`I2cBus`], empty until a chip on it asks.
#[derive(Default, Component)]
pub struct ClaimedI2cBus(Option<I2cDriver>);

/// The buses of a board, as the chips on them reach them.
#[derive(SystemParam)]
pub struct I2cBuses<'w, 's> {
	buses: Query<'w, 's, (&'static I2cBus, &'static mut ClaimedI2cBus)>,
}

impl I2cBuses<'_, '_> {
	/// The driver of the bus `chip` is on, claimed by the first to ask, so no
	/// chip's bring up waits on another system's.
	pub fn driver(&mut self, chip: &ChildOf) -> Result<I2cDriver> {
		let (bus, mut claimed) = self.buses.get_mut(chip.parent())?;
		if let Some(driver) = claimed.0 {
			return driver.xok();
		}
		let driver = bus.claim()?;
		claimed.0 = Some(driver);
		driver.xok()
	}
}

/// The driver of an [`I2cBus`], shared with any interrupt that reads a chip on
/// it: each transfer is made whole with interrupts held.
#[derive(Clone, Copy)]
pub struct I2cDriver(&'static Mutex<RefCell<I2c<'static, Blocking>>>);

impl I2cDriver {
	/// The chip at `address`.
	pub fn chip(self, address: u8) -> I2cChip {
		I2cChip {
			bus: self,
			address,
			sleeps: false,
		}
	}
}

/// A chip on an [`I2cBus`], its registers a byte each.
#[derive(Clone, Copy)]
pub struct I2cChip {
	bus: I2cDriver,
	address: u8,
	/// Whether a read it leaves unanswered may be it waking.
	sleeps: bool,
}

impl I2cChip {
	/// How often a read is tried again of a chip that sleeps, and how far
	/// apart in milliseconds.
	const WAKE_RETRIES: (usize, u32) = (10, 20);

	/// The chip as one that sleeps while its bus is idle, a read waiting for it
	/// to wake, so never one to make from an interrupt.
	pub fn that_sleeps(mut self) -> Self {
		self.sleeps = true;
		self
	}

	/// One transfer, whole.
	fn transfer<T>(
		&self,
		func: impl FnOnce(&mut I2c<'static, Blocking>) -> T,
	) -> T {
		critical_section::with(|cs| func(&mut self.bus.0.borrow_ref_mut(cs)))
	}

	/// Reads from `register` on into `buffer`.
	pub fn read(&self, register: u8, buffer: &mut [u8]) -> Result {
		let (retries, apart) = Self::WAKE_RETRIES;
		let mut left = if self.sleeps { retries } else { 0 };
		loop {
			let read = self.transfer(|i2c| {
				i2c.write_read(self.address, &[register], buffer)
			});
			match read {
				Ok(()) => return OK,
				Err(_) if left > 0 => {
					left -= 1;
					Delay::new().delay_millis(apart);
				}
				Err(err) => return Err(self.error("read", register, err)),
			}
		}
	}

	/// Reads `register`.
	pub fn read8(&self, register: u8) -> Result<u8> {
		let mut value = [0u8];
		self.read(register, &mut value)?;
		value[0].xok()
	}

	/// Writes `register`.
	pub fn write8(&self, register: u8, value: u8) -> Result {
		self.transfer(|i2c| i2c.write(self.address, &[register, value]))
			.map_err(|err| self.error("write", register, err))
	}

	/// Writes `register` as `func` of what it holds.
	pub fn update8(&self, register: u8, func: impl FnOnce(u8) -> u8) -> Result {
		let value = self.read8(register)?;
		self.write8(register, func(value))
	}

	/// Refuses a chip whose `register` does not hold its `id`.
	pub fn expect_id(&self, register: u8, id: u8) -> Result {
		let found = self.read8(register)?;
		if found != id {
			bevybail!(
				"the chip at {:#04x} is {found:#04x}, expected {id:#04x}",
				self.address
			);
		}
		OK
	}

	fn error(
		&self,
		verb: &str,
		register: u8,
		err: esp_hal::i2c::master::Error,
	) -> BevyError {
		bevyhow!(
			"i2c {verb} {register:#04x} of {:#04x}: {err:?}",
			self.address
		)
	}
}
