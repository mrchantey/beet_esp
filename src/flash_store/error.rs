//! What a store on flash refuses, by name.
use alloc::string::String;
use core::fmt;

/// The result of an operation on a store on flash.
pub type FlashStoreResult<T = ()> = Result<T, FlashStoreError>;

/// Why a store on flash refused an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashStoreError {
	/// The `store` partition was not found, and why.
	NoPartition(String),
	/// The partition is not the one the firmware was built for.
	Partition {
		/// Where it starts.
		offset: u32,
		/// Its length.
		len: u32,
		/// The length the firmware was built for.
		expected: u32,
	},
	/// The store is in a format this firmware does not read, by the version its
	/// header names.
	Format(u32),
	/// A store was made and littlefs finds it corrupt.
	Damaged,
	/// The path is longer than a file's can be.
	PathTooLong {
		/// The path as given.
		path: String,
		/// Its length on flash, where `%`, a control character and each byte
		/// outside ASCII take three.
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
	/// The flash refused a read, a write or an erase, its reason logged.
	Flash,
	/// Any other littlefs error, by its code.
	Littlefs(i32),
}

impl fmt::Display for FlashStoreError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::NoPartition(reason) => write!(f, "{reason}"),
			Self::Partition {
				offset,
				len,
				expected,
			} => write!(
				f,
				"the store's partition is {len:#x} bytes at {offset:#x}, and \
				 this firmware is built for {expected:#x} from the start of a \
				 sector: flash the layout it carries"
			),
			Self::Format(version) => write!(
				f,
				"the store on flash is in format {version}, which this \
				 firmware does not read: flash the one that wrote it, or \
				 remove the store to start again"
			),
			Self::Damaged => write!(
				f,
				"the store on flash is damaged and was left as it is: remove \
				 the store to start again"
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

impl FlashStoreError {
	/// Why a littlefs would not mount: only a corrupt one is damage, never one
	/// the flash refused to read.
	pub(super) fn unmounted(error: littlefs2::io::Error) -> Self {
		match error {
			littlefs2::io::Error::CORRUPTION => Self::Damaged,
			error => error.into(),
		}
	}
}

impl From<littlefs2::io::Error> for FlashStoreError {
	fn from(error: littlefs2::io::Error) -> Self {
		match error {
			littlefs2::io::Error::IO => Self::Flash,
			error => Self::Littlefs(error.code()),
		}
	}
}
