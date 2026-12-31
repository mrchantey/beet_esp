//! [`SimFlash`], a NOR flash in memory whose power can be cut at any write or
//! erase, which leaves anything at all where it was at work, as
//! [`NorFlash`] promises no more.
use super::engine::SECTOR;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use embedded_storage::nor_flash::ErrorType;
use embedded_storage::nor_flash::NorFlash;
use embedded_storage::nor_flash::NorFlashError;
use embedded_storage::nor_flash::NorFlashErrorKind;
use embedded_storage::nor_flash::ReadNorFlash;

/// A NOR flash in memory: a write only clears bits and an erase sets a whole
/// sector's. Its clones share the same flash.
#[derive(Clone)]
pub struct SimFlash(Rc<RefCell<Inner>>);

struct Inner {
	data: Vec<u8>,
	/// The writes and erases left before the power goes.
	budget: Option<u64>,
	dead: bool,
	/// The reads left before each is refused.
	reads: Option<u64>,
	/// Writes asking a cleared bit to be set, which a real flash cannot.
	illegal: usize,
	seed: u64,
}

/// The power is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerCut;

impl NorFlashError for PowerCut {
	fn kind(&self) -> NorFlashErrorKind { NorFlashErrorKind::Other }
}

impl SimFlash {
	/// An erased flash of `len` bytes.
	pub fn erased(len: usize) -> Self { Self::from_image(vec![0xff; len], 1) }

	/// A flash holding `data`, its cuts drawn from `seed`.
	pub fn from_image(data: Vec<u8>, seed: u64) -> Self {
		Self(Rc::new(RefCell::new(Inner {
			data,
			budget: None,
			reads: None,
			dead: false,
			illegal: 0,
			seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
		})))
	}

	/// What it holds.
	pub fn image(&self) -> Vec<u8> { self.0.borrow().data.clone() }

	/// Cut the power during the write or erase after `count` more.
	pub fn cut_after(&self, count: u64) {
		self.0.borrow_mut().budget = Some(count);
	}

	/// Refuse every read after `count` more.
	pub fn refuse_reads_after(&self, count: u64) {
		self.0.borrow_mut().reads = Some(count);
	}

	/// Whether the power went.
	pub fn is_dead(&self) -> bool { self.0.borrow().dead }

	/// How many writes asked for what a real flash cannot do.
	pub fn illegal_writes(&self) -> usize { self.0.borrow().illegal }
}

impl Inner {
	/// Take one write or erase of the budget, answering whether the power goes
	/// during it.
	fn spend(&mut self) -> Result<bool, PowerCut> {
		if self.dead {
			return Err(PowerCut);
		}
		match &mut self.budget {
			Some(0) => {
				self.dead = true;
				Ok(true)
			}
			Some(left) => {
				*left -= 1;
				Ok(false)
			}
			None => Ok(false),
		}
	}

	fn random(&mut self) -> u64 {
		self.seed ^= self.seed << 13;
		self.seed ^= self.seed >> 7;
		self.seed ^= self.seed << 17;
		self.seed >> 24
	}
}

impl ErrorType for SimFlash {
	type Error = PowerCut;
}

impl ReadNorFlash for SimFlash {
	const READ_SIZE: usize = 4;

	fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), PowerCut> {
		let mut inner = self.0.borrow_mut();
		if inner.dead || inner.reads == Some(0) {
			return Err(PowerCut);
		}
		inner.reads = inner.reads.map(|left| left - 1);
		bytes.copy_from_slice(&inner.data[offset as usize..][..bytes.len()]);
		Ok(())
	}

	fn capacity(&self) -> usize { self.0.borrow().data.len() }
}

impl NorFlash for SimFlash {
	const WRITE_SIZE: usize = 4;
	const ERASE_SIZE: usize = SECTOR;

	fn erase(&mut self, from: u32, to: u32) -> Result<(), PowerCut> {
		for start in (from as usize..to as usize).step_by(SECTOR) {
			let mut inner = self.0.borrow_mut();
			let cut = inner.spend()?;
			for index in start..start + SECTOR {
				// a cut erase promises nothing of what it leaves
				inner.data[index] =
					if cut { inner.random() as u8 } else { 0xff };
			}
			if cut {
				return Err(PowerCut);
			}
		}
		Ok(())
	}

	fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), PowerCut> {
		assert!(offset % 4 == 0 && bytes.len() % 4 == 0, "unaligned write");
		let mut inner = self.0.borrow_mut();
		let cut = inner.spend()?;
		for (index, byte) in bytes.iter().enumerate() {
			let old = inner.data[offset as usize + index];
			inner.illegal += usize::from(!cut && old & byte != *byte);
			// nor does a cut write of any word it was to write
			inner.data[offset as usize + index] = if cut {
				inner.random() as u8
			} else {
				old & byte
			};
		}
		if cut { Err(PowerCut) } else { Ok(()) }
	}
}
