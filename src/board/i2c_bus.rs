//! An I2C bus several chips share, each chip a child of its bus.
use super::Hardware;
use alloc::boxed::Box;
use beet::prelude::*;
use core::cell::RefCell;
use critical_section::Mutex;
use esp_hal::Blocking;
use esp_hal::i2c::master::Config;
use esp_hal::i2c::master::I2c;
use esp_hal::peripherals::I2C0;
use esp_hal::time::Rate;

/// The I2C0 bus, as a board declares it, its chips' entities its children.
/// [`attach_i2c_buses`] claims it, and each chip's driver reaches the chip
/// through its [`I2cDriver`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct I2cBus {
	/// The data pin.
	pub sda: u8,
	/// The clock pin.
	pub scl: u8,
	/// The bus clock, in hertz.
	pub frequency_hz: u32,
}

/// The driver of an [`I2cBus`], shared with any interrupt that reads a chip on
/// it: each transfer is made whole with interrupts held.
#[derive(Clone, Copy, Component)]
pub struct I2cDriver(&'static Mutex<RefCell<I2c<'static, Blocking>>>);

impl I2cDriver {
	/// The chip at `address`.
	pub fn chip(self, address: u8) -> I2cChip { I2cChip { bus: self, address } }
}

/// A chip on an [`I2cBus`], its registers a byte each.
#[derive(Clone, Copy)]
pub struct I2cChip {
	bus: I2cDriver,
	address: u8,
}

impl I2cChip {
	/// One transfer, whole.
	fn transfer<T>(
		&self,
		func: impl FnOnce(&mut I2c<'static, Blocking>) -> T,
	) -> T {
		critical_section::with(|cs| func(&mut self.bus.0.borrow_ref_mut(cs)))
	}

	/// Reads from `register` on into `buffer`.
	pub fn read(&self, register: u8, buffer: &mut [u8]) -> Result {
		self.transfer(|i2c| i2c.write_read(self.address, &[register], buffer))
			.map_err(|err| self.error("read", register, err))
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

/// Claims each [`I2cBus`] added, before the chips on it are brought up.
pub fn attach_i2c_buses(world: &mut World) -> Result {
	let added = world
		.query_filtered::<(Entity, &I2cBus), Added<I2cBus>>()
		.iter(world)
		.map(|(entity, bus)| (entity, *bus))
		.collect::<Vec<_>>();
	for (entity, bus) in added {
		let i2c = I2c::new(
			Hardware::bus::<I2C0<'static>>()?,
			Config::default().with_frequency(Rate::from_hz(bus.frequency_hz)),
		)?
		.with_sda(Hardware::pin(bus.sda)?)
		.with_scl(Hardware::pin(bus.scl)?);
		let shared = Box::leak(Box::new(Mutex::new(RefCell::new(i2c))));
		world.entity_mut(entity).insert(I2cDriver(shared));
	}
	OK
}
