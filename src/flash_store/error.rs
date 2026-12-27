//! What a store on flash refuses, by name.
use alloc::string::String;
use core::fmt;

/// The result of an operation on a store on flash.
pub type FlashStoreResult<T = ()> = Result<T, FlashStoreError>;

/// Why a store on flash refused an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashStoreError {
	/// The flash has no `store` partition.
	NoPartition,
	/// The partition is not the one the firmware was built for.
	Partition {
		/// Where it starts.
		offset: u32,
		/// Its length.
		len: u32,
		/// The length the firmware was built for.
		expected: u32,
	},
	/// The store was written by a firmware with another layout.
	Version(u32),
	/// A store was made and will not mount, by littlefs's error code.
	Damaged(i32),
	/// The path is longer than a file's can be.
	PathTooLong {
		/// The path as given.
		path: String,
		/// Its length on flash, where each byte outside ASCII takes three.
		encoded: usize,
		/// The longest taken.
		max: usize,
	},
	/// A blob is at a folder of the path, or a folder at the path itself.
	Folder {
		/// The path as given.
		path: String,
	},
	/// The blob does not fit beside what is stored.
	Full {
		/// The path as given.
		path: String,
		/// The blob's size in bytes.
		size: u64,
	},
	/// The flash refused a read, a write or an erase.
	Flash,
	/// Any other littlefs error, by its code.
	Littlefs(i32),
}

impl fmt::Display for FlashStoreError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::NoPartition => write!(
				f,
				"no `store` partition: flash a firmware built for this board"
			),
			Self::Partition {
				offset,
				len,
				expected,
			} => write!(
				f,
				"the store's partition is {len:#x} bytes at {offset:#x}, and \
				 this firmware is built for {expected:#x}: flash the layout it \
				 carries"
			),
			Self::Version(version) => write!(
				f,
				"the store on flash has layout {version}, which this firmware \
				 does not read: remove the store to start again"
			),
			Self::Damaged(code) => write!(
				f,
				"the store on flash is damaged and was left as it is (littlefs \
				 {code}): remove the store to start again"
			),
			Self::PathTooLong { path, encoded, max } => write!(
				f,
				"`{path}` takes {encoded} bytes on flash, and a path has at \
				 most {max}"
			),
			Self::Folder { path } => write!(
				f,
				"`{path}` cannot be a blob: a folder is there, or a blob is \
				 where it needs a folder"
			),
			Self::Full { path, size } => write!(
				f,
				"the store on flash is too full for `{path}`, {size} bytes"
			),
			Self::Flash => write!(f, "the flash refused an operation"),
			Self::Littlefs(code) => write!(f, "littlefs error {code}"),
		}
	}
}

impl core::error::Error for FlashStoreError {}

impl From<littlefs2::io::Error> for FlashStoreError {
	fn from(error: littlefs2::io::Error) -> Self {
		match error {
			littlefs2::io::Error::IO => Self::Flash,
			error => Self::Littlefs(error.code()),
		}
	}
}
