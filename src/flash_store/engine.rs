//! [`FlashBlobs`], blobs at paths in a partition of any NOR flash.
use super::error::FlashStoreError;
use super::error::FlashStoreResult;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;
use beet::prelude::error;
use beet::prelude::percent_ext;
use core::ops::Range;
use embedded_storage::nor_flash::NorFlash;
use littlefs2::fs::Allocation;
use littlefs2::fs::File;
use littlefs2::fs::FileAllocation;
use littlefs2::fs::Filesystem;
use littlefs2::io::Error;
use littlefs2::io::SeekFrom;
use littlefs2::path::PathBuf;

/// The erase unit of the flash, and littlefs's block.
pub const SECTOR: usize = 4096;

/// The folder holding every blob, so none collides with [`STAGED`].
const ROOT: &str = "blobs";
/// Where a blob is written before it is renamed into place.
const STAGED: &str = "staged";
/// What a path holds as it is, beside letters and digits: printable ASCII, all
/// littlefs2 can name, but for the `%` opening an escape.
const NAMED: &str = " !\"#$&'()*+,-./:;<=>?@[\\]^_`{|}~";

/// Blobs at paths in a partition of a NOR flash, each write whole or absent
/// whenever the power goes.
///
/// ## On flash
///
/// The first sector holds a [`Header`], and littlefs fills the `BLOCKS`
/// sectors after it. The header is written once the format beneath it has
/// finished, so:
///
/// - without one nothing was ever stored, and the first write formats
/// - with one a littlefs that will not mount is reported and left as it is
///   until [`remove_store`](Self::remove_store)
///
/// A blob is a file at its path under `blobs`, each byte littlefs cannot name
/// percent encoded. It is written beside them, then renamed into place. A
/// folder is only the blobs in it, and what a cut write leaves, a staged blob
/// or a folder with none, goes at the next mount.
pub struct FlashBlobs<Flash: 'static + NorFlash, const BLOCKS: usize> {
	/// Where the partition starts in the flash.
	offset: u32,
	state: State<Flash, BLOCKS>,
}

enum State<Flash: 'static + NorFlash, const BLOCKS: usize> {
	/// Nothing is stored, the next write formats.
	Absent(Disk<Flash, BLOCKS>),
	Mounted(Mount<Flash, BLOCKS>),
	/// A store that cannot be used, and why: every use of it answers that.
	Refused(Disk<Flash, BLOCKS>, FlashStoreError),
	/// Between two of the above.
	Moving,
}

/// A blob as a listing names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashBlob {
	/// Its path in the store.
	pub path: String,
	/// Its size in bytes.
	pub size: u64,
}

/// The immediate children of one folder, by name.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FlashFolder {
	/// The folders holding at least one blob.
	pub folders: Vec<String>,
	/// The blobs.
	pub files: Vec<String>,
}

impl<Flash: 'static + NorFlash, const BLOCKS: usize> FlashBlobs<Flash, BLOCKS> {
	/// The partition's length this is built for, its header's sector included.
	pub const LEN: usize = (BLOCKS + 1) * SECTOR;

	/// Open the partition of `len` bytes at `offset` in `flash`, writing
	/// nothing to a store never made.
	///
	/// ## Errors
	///
	/// Errors when the partition is another length than this is built for, or
	/// starts inside a sector. A store that cannot be used opens, and each use
	/// of it errors.
	pub fn open(flash: Flash, offset: u32, len: u32) -> FlashStoreResult<Self> {
		if len as usize != Self::LEN || offset as usize % SECTOR != 0 {
			return Err(FlashStoreError::Partition {
				offset,
				len,
				expected: Self::LEN as u32,
			});
		}
		let mut disk = Disk { flash, offset };
		let state = match disk.header()? {
			Header::Missing => State::Absent(disk),
			Header::Unknown(version) => {
				State::Refused(disk, FlashStoreError::Format(version))
			}
			Header::Current => State::mount(disk),
		};
		Ok(Self { offset, state })
	}

	/// Whether the store was made, usable or not.
	pub fn store_exists(&self) -> bool {
		!matches!(self.state, State::Absent(_))
	}

	/// Make the store if it is not there.
	pub fn create_store(&mut self) -> FlashStoreResult {
		self.mount_or_format().map(|_| ())
	}

	/// Remove the store and every blob in it, one that cannot be used too: the
	/// one way back from damage.
	pub fn remove_store(&mut self) -> FlashStoreResult {
		let mut disk = match core::mem::replace(&mut self.state, State::Moving)
		{
			State::Absent(disk) | State::Refused(disk, _) => disk,
			State::Mounted(mount) => mount.into_disk(),
			State::Moving => return Err(FlashStoreError::Flash),
		};
		// one erase, before which it is all there and after which none of it
		let erased = disk.erase_header();
		self.state = match erased {
			Ok(()) => State::Absent(disk),
			Err(_) => State::Refused(disk, FlashStoreError::Flash),
		};
		erased
	}

	/// Write `body` at `path`, what was there replaced in one step once all of
	/// it is on flash. `pause` is awaited after each sector's worth, for
	/// whatever else the executor has to do.
	///
	/// ## Errors
	///
	/// Errors with the old blob still there when the path cannot be a file's,
	/// or the body does not fit beside it.
	pub async fn put(
		&mut self,
		path: &str,
		body: &[u8],
		pause: impl AsyncFn(),
	) -> FlashStoreResult {
		let target = Self::file_path(path)?;
		let mount = self.mount_or_format()?;
		let staged = self::path(STAGED)?;
		let written = async {
			mount.write(&staged, body, pause).await?;
			mount.place(&staged, &target)
		}
		.await;
		written.map_err(|error| {
			// the space goes back, and a folder made for it
			mount.fs().remove(&staged).ok();
			mount.prune(&target);
			match error {
				Error::NO_SPACE => FlashStoreError::Full {
					path: path.to_string(),
					size: body.len() as u64,
				},
				Error::PATH_IS_DIR
				| Error::PATH_NOT_DIR
				| Error::DIR_NOT_EMPTY
				| Error::ENTRY_ALREADY_EXISTED => FlashStoreError::Folder {
					path: path.to_string(),
				},
				error => error.into(),
			}
		})
	}

	/// The blob at `path`, `None` where there is none.
	pub fn get(&mut self, path: &str) -> FlashStoreResult<Option<Vec<u8>>> {
		self.get_range(path, 0..u64::MAX)
	}

	/// The bytes of the blob at `path` within `range`, fewer where it ends
	/// first, `None` where there is no blob.
	pub fn get_range(
		&mut self,
		path: &str,
		range: Range<u64>,
	) -> FlashStoreResult<Option<Vec<u8>>> {
		let Some((mount, target)) = self.find(path)? else {
			return Ok(None);
		};
		mount
			.fs()
			.open_file_and_then(&target, |file| {
				let len = file.len()? as u64;
				let start = range.start.min(len);
				let end = range.end.clamp(start, len);
				let mut body = vec![0; (end - start) as usize];
				file.seek(SeekFrom::Start(start as u32))?;
				read_exact(file, &mut body)?;
				Ok(body)
			})
			.map(Some)
			.or_else(absent)
	}

	/// Hand `each` the blob at `path` a sector's worth at a time, answering its
	/// size, `None` where there is no blob.
	pub fn read_pieces(
		&mut self,
		path: &str,
		mut each: impl FnMut(&[u8]),
	) -> FlashStoreResult<Option<u64>> {
		let Some((mount, target)) = self.find(path)? else {
			return Ok(None);
		};
		mount
			.fs()
			.open_file_and_then(&target, |file| {
				let len = file.len()?;
				let mut piece = vec![0; len.min(SECTOR)];
				let mut left = len;
				while left > 0 {
					let piece = &mut piece[..left.min(SECTOR)];
					read_exact(file, piece)?;
					each(piece);
					left -= piece.len();
				}
				Ok(len as u64)
			})
			.map(Some)
			.or_else(absent)
	}

	/// The size of the blob at `path`, `None` where there is none, its bytes
	/// not read.
	pub fn size(&mut self, path: &str) -> FlashStoreResult<Option<u64>> {
		let Some((mount, target)) = self.find(path)? else {
			return Ok(None);
		};
		mount
			.fs()
			.metadata(&target)
			.map(|found| found.is_file().then_some(found.len() as u64))
			.or_else(absent)
	}

	/// Remove the blob at `path` and each folder it leaves empty, answering
	/// whether there was one.
	pub fn remove(&mut self, path: &str) -> FlashStoreResult<bool> {
		if self.size(path)?.is_none() {
			return Ok(false);
		}
		let Some((mount, target)) = self.find(path)? else {
			return Ok(false);
		};
		mount.fs().remove(&target)?;
		mount.prune(&target);
		Ok(true)
	}

	/// Every blob beneath the folder `path`, the whole store for an empty one,
	/// by its path in the store and in that path's order.
	pub fn list(&mut self, path: &str) -> FlashStoreResult<Vec<FlashBlob>> {
		let Some((mount, target)) = self.find(path)? else {
			return Ok(Vec::new());
		};
		let mut found = Vec::new();
		mount.walk(target.as_str(), &mut found)?;
		let root = ROOT.len() + 1;
		let mut blobs = found
			.into_iter()
			.map(|(path, size)| FlashBlob {
				path: percent_ext::decode(&path[root..], false).into(),
				size,
			})
			.collect::<Vec<_>>();
		blobs.sort_by(|left, right| left.path.cmp(&right.path));
		Ok(blobs)
	}

	/// The immediate children of the folder `path`, a missing one empty.
	pub fn list_folder(&mut self, path: &str) -> FlashStoreResult<FlashFolder> {
		let Some((mount, target)) = self.find(path)? else {
			return Ok(FlashFolder::default());
		};
		let mut folder = FlashFolder::default();
		for entry in mount.entries(target.as_str())? {
			match entry.size {
				Some(_) => &mut folder.files,
				None => &mut folder.folders,
			}
			.push(percent_ext::decode(&entry.name, false).into());
		}
		folder.folders.sort();
		folder.files.sort();
		Ok(folder)
	}

	/// The mounted store and `path` in it, `None` for a store not made.
	fn find(
		&mut self,
		path: &str,
	) -> FlashStoreResult<Option<(&mut Mount<Flash, BLOCKS>, PathBuf)>> {
		let target = match path.is_empty() {
			true => self::path(ROOT)?,
			false => Self::file_path(path)?,
		};
		match &mut self.state {
			State::Absent(_) => Ok(None),
			State::Mounted(mount) => Ok(Some((mount, target))),
			State::Refused(_, error) => Err(error.clone()),
			State::Moving => Err(FlashStoreError::Flash),
		}
	}

	/// The mounted store, made first where it was not.
	fn mount_or_format(
		&mut self,
	) -> FlashStoreResult<&mut Mount<Flash, BLOCKS>> {
		if matches!(self.state, State::Absent(_)) {
			let State::Absent(mut disk) =
				core::mem::replace(&mut self.state, State::Moving)
			else {
				unreachable!()
			};
			self.state = match disk.format() {
				Ok(()) => State::mount(disk),
				Err(error) => {
					self.state = State::Absent(disk);
					return Err(error);
				}
			};
		}
		match &mut self.state {
			State::Mounted(mount) => Ok(mount),
			State::Refused(_, error) => Err(error.clone()),
			_ => Err(FlashStoreError::Flash),
		}
	}

	/// Where the partition starts in the flash.
	pub fn offset(&self) -> u32 { self.offset }

	/// The littlefs path of the blob at `path`.
	fn file_path(path: &str) -> FlashStoreResult<PathBuf> {
		let file = format!("{ROOT}/{}", percent_ext::encode(path, NAMED));
		PathBuf::try_from(file.as_str()).map_err(|_| {
			FlashStoreError::PathTooLong {
				path: path.to_string(),
				encoded: file.len() - ROOT.len() - 1,
				max: PathBuf::MAX_SIZE - ROOT.len() - 1,
			}
		})
	}
}

/// Whether a partition's store was ever made: `beetblob`, a version, then that
/// version's complement.
///
/// An erase or a write cut short can leave any bytes, which are no header
/// unless twelve in a row are a header's.
enum Header {
	/// No store was made, or its first format was cut short.
	Missing,
	Current,
	/// A store another version of this wrote.
	Unknown(u32),
}

impl Header {
	const MAGIC: &'static [u8; 8] = b"beetblob";
	const VERSION: u32 = 1;
	const LEN: usize = 16;

	fn encode() -> [u8; Self::LEN] {
		let mut bytes = [0; Self::LEN];
		bytes[..8].copy_from_slice(Self::MAGIC);
		bytes[8..12].copy_from_slice(&Self::VERSION.to_le_bytes());
		bytes[12..].copy_from_slice(&(!Self::VERSION).to_le_bytes());
		bytes
	}

	fn decode(bytes: &[u8; Self::LEN]) -> Self {
		let word = |at: usize| {
			u32::from_le_bytes([
				bytes[at],
				bytes[at + 1],
				bytes[at + 2],
				bytes[at + 3],
			])
		};
		let version = word(8);
		match bytes[..8] == Self::MAGIC[..] && word(12) == !version {
			false => Self::Missing,
			true if version == Self::VERSION => Self::Current,
			true => Self::Unknown(version),
		}
	}
}

/// The partition as littlefs addresses it, past the header's sector.
struct Disk<Flash, const BLOCKS: usize> {
	flash: Flash,
	offset: u32,
}

impl<Flash: 'static + NorFlash, const BLOCKS: usize> Disk<Flash, BLOCKS> {
	/// Say why the flash refused, which littlefs's one code for it cannot.
	fn refused(refusal: Flash::Error) -> Error {
		error!("flash store: the flash refused: {refusal:?}");
		Error::IO
	}

	fn header(&mut self) -> FlashStoreResult<Header> {
		let mut bytes = [0; Header::LEN];
		self.flash
			.read(self.offset, &mut bytes)
			.map_err(Self::refused)?;
		Ok(Header::decode(&bytes))
	}

	fn erase_header(&mut self) -> FlashStoreResult {
		self.flash
			.erase(self.offset, self.offset + SECTOR as u32)
			.map_err(Self::refused)?;
		Ok(())
	}

	/// An empty littlefs, then the header saying it is one.
	fn format(&mut self) -> FlashStoreResult {
		self.erase_header()?;
		Filesystem::format(self)?;
		self.flash
			.write(self.offset, &Header::encode())
			.map_err(Self::refused)?;
		Ok(())
	}

	fn address(&self, offset: usize) -> u32 {
		self.offset + (SECTOR + offset) as u32
	}
}

impl<Flash: 'static + NorFlash, const BLOCKS: usize> littlefs2::driver::Storage
	for Disk<Flash, BLOCKS>
{
	const READ_SIZE: usize = 16;
	const WRITE_SIZE: usize = 16;
	const BLOCK_SIZE: usize = SECTOR;
	const BLOCK_COUNT: usize = BLOCKS;
	const BLOCK_CYCLES: isize = 500;
	type CACHE_SIZE = littlefs2::consts::U256;
	type LOOKAHEAD_SIZE = littlefs2::consts::U4;

	fn read(
		&mut self,
		offset: usize,
		bytes: &mut [u8],
	) -> littlefs2::io::Result<usize> {
		self.flash
			.read(self.address(offset), bytes)
			.map_err(Self::refused)?;
		Ok(bytes.len())
	}

	fn write(
		&mut self,
		offset: usize,
		bytes: &[u8],
	) -> littlefs2::io::Result<usize> {
		self.flash
			.write(self.address(offset), bytes)
			.map_err(Self::refused)?;
		Ok(bytes.len())
	}

	fn erase(
		&mut self,
		offset: usize,
		len: usize,
	) -> littlefs2::io::Result<usize> {
		let from = self.address(offset);
		self.flash
			.erase(from, from + len as u32)
			.map_err(Self::refused)?;
		Ok(len)
	}
}

/// A mounted littlefs owning the disk and the buffers it borrows.
struct Mount<Flash: 'static + NorFlash, const BLOCKS: usize> {
	/// `None` only as this is taken apart, before what it borrows is freed.
	fs: Option<Filesystem<'static, Disk<Flash, BLOCKS>>>,
	buffers: *mut Allocation<Disk<Flash, BLOCKS>>,
	disk: *mut Disk<Flash, BLOCKS>,
}

/// One child of a littlefs folder, its name and path still encoded.
struct Entry {
	name: String,
	path: String,
	/// Its size, `None` for a folder.
	size: Option<u64>,
}

impl<Flash: 'static + NorFlash, const BLOCKS: usize> State<Flash, BLOCKS> {
	/// Mount `disk`, or say why not.
	fn mount(disk: Disk<Flash, BLOCKS>) -> Self {
		let buffers = Box::into_raw(Box::new(Filesystem::allocate()));
		let disk = Box::into_raw(Box::new(disk));
		// SAFETY: both live until `Mount` drops them, after the filesystem
		let mounted =
			Filesystem::mount(unsafe { &mut *buffers }, unsafe { &mut *disk });
		match mounted {
			Ok(fs) => {
				let mount = Mount {
					fs: Some(fs),
					buffers,
					disk,
				};
				// what a cut write or remove left, which stays where this fails
				path(STAGED)
					.and_then(|staged| mount.fs().remove(&staged))
					.ok();
				if let Ok(true) = mount.prune_beneath(ROOT) {
					path(ROOT)
						.and_then(|root| mount.fs().remove_dir(&root))
						.ok();
				}
				Self::Mounted(mount)
			}
			Err(error) => {
				// SAFETY: the failed mount kept neither
				drop(unsafe { Box::from_raw(buffers) });
				Self::Refused(
					*unsafe { Box::from_raw(disk) },
					FlashStoreError::unmounted(error),
				)
			}
		}
	}
}

impl<Flash: 'static + NorFlash, const BLOCKS: usize> Mount<Flash, BLOCKS> {
	fn fs(&self) -> &Filesystem<'static, Disk<Flash, BLOCKS>> {
		self.fs.as_ref().expect("mounted until dropped")
	}

	/// Unmount, keeping the disk.
	fn into_disk(mut self) -> Disk<Flash, BLOCKS> {
		self.fs = None;
		// SAFETY: made by `State::mount`, borrowed by the filesystem alone, and
		// not freed again, `drop` never running
		let disk = unsafe {
			drop(Box::from_raw(self.buffers));
			*Box::from_raw(self.disk)
		};
		core::mem::forget(self);
		disk
	}

	/// Write `body` to the file at `path`, a sector's worth at a time.
	async fn write(
		&self,
		path: &PathBuf,
		body: &[u8],
		pause: impl AsyncFn(),
	) -> littlefs2::io::Result<()> {
		let mut buffers = Box::new(File::allocate());
		let file = OpenFile::create(self.fs(), &mut buffers, path)?;
		for piece in body.chunks(SECTOR) {
			let mut left = piece;
			while !left.is_empty() {
				let count = file.file().write(left)?;
				left = &left[count..];
			}
			pause().await;
		}
		file.close()
	}

	/// Rename `staged` over `target`, its folders made first.
	fn place(
		&self,
		staged: &PathBuf,
		target: &PathBuf,
	) -> littlefs2::io::Result<()> {
		if let Some((folder, _)) = target.as_str().rsplit_once('/') {
			self.fs().create_dir_all(&path(folder)?)?;
		}
		self.fs().rename(staged, target)
	}

	/// Remove each folder above `target` with nothing in it, up to the root.
	fn prune(&self, target: &PathBuf) {
		let mut target = target.as_str();
		while let Some((folder, _)) = target.rsplit_once('/') {
			// refused for one with anything in it, and for a blob, ie the `a`
			// of a refused `a/b`
			let removed =
				path(folder).and_then(|path| self.fs().remove_dir(&path));
			if removed.is_err() {
				return;
			}
			target = folder;
		}
	}

	/// The children of `folder`, a missing one or a file having none.
	fn entries(&self, folder: &str) -> littlefs2::io::Result<Vec<Entry>> {
		let found = self.fs().read_dir_and_then(&path(folder)?, |entries| {
			let mut found = Vec::new();
			for entry in entries {
				let entry = entry?;
				let name = entry.file_name().as_str();
				if matches!(name, "." | "..") {
					continue;
				}
				found.push(Entry {
					name: name.to_string(),
					path: format!("{folder}/{name}"),
					size: entry
						.file_type()
						.is_file()
						.then(|| entry.metadata().len() as u64),
				});
			}
			Ok(found)
		});
		match found {
			Err(Error::NO_SUCH_ENTRY | Error::PATH_NOT_DIR) => Ok(Vec::new()),
			found => found,
		}
	}

	/// Every file beneath `folder`, with its size.
	fn walk(
		&self,
		folder: &str,
		found: &mut Vec<(String, u64)>,
	) -> littlefs2::io::Result<()> {
		for entry in self.entries(folder)? {
			match entry.size {
				Some(size) => found.push((entry.path, size)),
				None => self.walk(&entry.path, found)?,
			}
		}
		Ok(())
	}

	/// Remove each folder beneath `folder` with no file in it, answering
	/// whether `folder` is left empty.
	fn prune_beneath(&self, folder: &str) -> littlefs2::io::Result<bool> {
		let mut empty = true;
		for entry in self.entries(folder)? {
			if entry.size.is_none() && self.prune_beneath(&entry.path)? {
				self.fs().remove_dir(&path(&entry.path)?)?;
			} else {
				empty = false;
			}
		}
		Ok(empty)
	}
}

impl<Flash: 'static + NorFlash, const BLOCKS: usize> Drop
	for Mount<Flash, BLOCKS>
{
	fn drop(&mut self) {
		self.fs = None;
		// SAFETY: made by `State::mount` and borrowed by the filesystem alone
		unsafe {
			drop(Box::from_raw(self.buffers));
			drop(Box::from_raw(self.disk));
		}
	}
}

/// A file held open across an await and closed however it is left, since
/// littlefs keeps a pointer to an open one.
struct OpenFile<'buffers, Flash: 'static + NorFlash, const BLOCKS: usize>(
	Option<File<'static, 'buffers, Disk<Flash, BLOCKS>>>,
);

impl<'buffers, Flash: 'static + NorFlash, const BLOCKS: usize>
	OpenFile<'buffers, Flash, BLOCKS>
{
	fn create(
		fs: &'buffers Filesystem<'static, Disk<Flash, BLOCKS>>,
		buffers: &'buffers mut Box<FileAllocation<Disk<Flash, BLOCKS>>>,
		path: &PathBuf,
	) -> littlefs2::io::Result<Self> {
		// SAFETY: `drop` closes it, before the boxed buffers can go
		unsafe { File::create(fs, buffers, path) }.map(|file| Self(Some(file)))
	}

	fn file(&self) -> &File<'static, 'buffers, Disk<Flash, BLOCKS>> {
		self.0.as_ref().expect("open until closed")
	}

	/// Close it, its last bytes written.
	fn close(mut self) -> littlefs2::io::Result<()> {
		match self.0.take() {
			// SAFETY: taken, so closed once
			Some(file) => unsafe { file.close() },
			None => Ok(()),
		}
	}
}

impl<Flash: 'static + NorFlash, const BLOCKS: usize> Drop
	for OpenFile<'_, Flash, BLOCKS>
{
	fn drop(&mut self) {
		if let Some(file) = self.0.take() {
			// SAFETY: taken, so closed once
			unsafe { file.close() }.ok();
		}
	}
}

/// `Ok(None)` for a path naming no file.
fn absent<T>(error: Error) -> FlashStoreResult<Option<T>> {
	match error {
		Error::NO_SUCH_ENTRY | Error::PATH_IS_DIR | Error::PATH_NOT_DIR => {
			Ok(None)
		}
		error => Err(error.into()),
	}
}

fn read_exact<Flash: 'static + NorFlash, const BLOCKS: usize>(
	file: &File<'_, '_, Disk<Flash, BLOCKS>>,
	mut bytes: &mut [u8],
) -> littlefs2::io::Result<()> {
	while !bytes.is_empty() {
		match file.read(bytes)? {
			0 => return Err(Error::CORRUPTION),
			count => bytes = &mut bytes[count..],
		}
	}
	Ok(())
}

/// A path already encoded, no longer than the file it was taken from.
fn path(encoded: &str) -> littlefs2::io::Result<PathBuf> {
	PathBuf::try_from(encoded).map_err(|_| Error::FILENAME_TOO_LONG)
}

// the power is cut at every write, over a flash held in memory: a host's work
#[cfg(all(test, not(feature = "device")))]
mod test {
	use super::super::sim::SimFlash;
	use super::*;
	use alloc::collections::BTreeMap;
	use alloc::collections::BTreeSet;
	use beet::prelude::*;

	/// 63 sectors under a header's.
	type Blobs = FlashBlobs<SimFlash, 63>;
	/// What a store should hold.
	type Model = BTreeMap<String, Vec<u8>>;

	/// Where the partition starts, so an address missing it reads elsewhere.
	const OFFSET: u32 = SECTOR as u32;

	fn flash() -> SimFlash { SimFlash::erased(OFFSET as usize + Blobs::LEN) }

	fn open(flash: &SimFlash) -> FlashStoreResult<Blobs> {
		Blobs::open(flash.clone(), OFFSET, Blobs::LEN as u32)
	}

	fn put(blobs: &mut Blobs, path: &str, body: &[u8]) -> FlashStoreResult {
		async_ext::block_on(blobs.put(path, body, async || {}))
	}

	/// A body no other seed makes.
	fn body(seed: usize, len: usize) -> Vec<u8> {
		(0..len)
			.map(|index| ((index * 31 + seed * 97) ^ (index >> 8)) as u8)
			.collect()
	}

	impl Blobs {
		/// Every folder of blobs on flash, those `list` cannot show too.
		fn folders(&mut self) -> BTreeSet<String> {
			fn walk(
				mount: &Mount<SimFlash, 63>,
				folder: &str,
				found: &mut BTreeSet<String>,
			) {
				for entry in mount.entries(folder).unwrap() {
					if entry.size.is_none() {
						walk(mount, &entry.path, found);
						found.insert(entry.path);
					}
				}
			}
			let mut found = BTreeSet::new();
			if let State::Mounted(mount) = &self.state {
				walk(mount, ROOT, &mut found);
			}
			found
		}
	}

	/// The folders holding `model`'s blobs, as they are on flash.
	fn folders_of(model: &Model) -> BTreeSet<String> {
		model
			.keys()
			.flat_map(|path| {
				let file = format!("{ROOT}/{path}");
				file.match_indices('/')
					.skip(1)
					.map(|(end, _)| file[..end].to_string())
					.collect::<Vec<_>>()
			})
			.collect()
	}

	fn read_all(blobs: &mut Blobs) -> FlashStoreResult<Model> {
		blobs
			.list("")?
			.into_iter()
			.map(|blob| {
				let body = blobs.get(&blob.path)?.unwrap();
				(body.len() as u64).xpect_eq(blob.size);
				Ok((blob.path, body))
			})
			.collect()
	}

	enum Step {
		Put(String, Vec<u8>),
		Remove(String),
	}

	impl Step {
		/// Puts of many sizes and removes over a few paths, in folders two deep.
		fn workload(count: usize) -> Vec<Self> {
			const SIZES: [usize; 7] = [0, 17, 300, 1500, 4096, 9000, 20_000];
			let mut live = Vec::<String>::new();
			let mut seed = 12345u64;
			let mut next = |max: usize| {
				seed = seed
					.wrapping_mul(6364136223846793005)
					.wrapping_add(1442695040888963407);
				(seed >> 33) as usize % max
			};
			(0..count)
				.map(|index| {
					let path = format!(
						"folder{}/sub{}/blob-{}.json",
						next(2),
						next(2),
						next(3)
					);
					let found = live.iter().position(|live| *live == path);
					match found {
						Some(found) if next(4) == 0 => {
							live.remove(found);
							Self::Remove(path)
						}
						found => {
							if found.is_none() {
								live.push(path.clone());
							}
							Self::Put(path, body(index, SIZES[next(7)]))
						}
					}
				})
				.collect()
		}

		fn run(&self, blobs: &mut Blobs) -> FlashStoreResult {
			match self {
				Self::Put(path, body) => put(blobs, path, body),
				Self::Remove(path) => blobs.remove(path).map(|_| ()),
			}
		}

		fn apply(&self, model: &mut Model) {
			match self {
				Self::Put(path, body) => {
					model.insert(path.clone(), body.clone())
				}
				Self::Remove(path) => model.remove(path),
			};
		}
	}

	/// The power cut at every write and erase of each step, the first format's
	/// among them, and at some of the recovery's: the store is as it was before
	/// the step or after it, and still writes.
	#[beet::test]
	fn survives_every_power_cut() {
		let mut image = flash().image();
		let mut model = Model::new();
		let mut cuts = 0;
		for (index, step) in Step::workload(60).iter().enumerate() {
			let mut after = model.clone();
			step.apply(&mut after);
			for cut in 0u64.. {
				let seed = index as u64 * 7919 + cut + 1;
				let flash = SimFlash::from_image(image.clone(), seed);
				let mut blobs = open(&flash).unwrap();
				flash.cut_after(cut);
				let ran = step.run(&mut blobs);
				drop(blobs);
				let finished = !flash.is_dead();
				if finished {
					ran.unwrap();
				}
				// a second cut as it recovers, then the power back for good
				let recovering = SimFlash::from_image(flash.image(), seed + 5);
				if cut % 3 == 1 {
					recovering.cut_after(cut % 5);
					open(&recovering).ok();
				}
				let flash = SimFlash::from_image(recovering.image(), 1);
				let mut blobs = open(&flash).unwrap();
				let found = read_all(&mut blobs).unwrap();
				assert!(
					found == model || found == after,
					"step {index} cut {cut} left neither the old store nor \
					 the new"
				);
				blobs.folders().xpect_eq(folders_of(&found));
				put(&mut blobs, "after/cut", b"still writes").unwrap();
				blobs
					.get("after/cut")
					.unwrap()
					.unwrap()
					.xpect_eq(b"still writes".to_vec());
				if finished {
					image = recovering.image();
					break;
				}
				cuts += 1;
			}
			model = after;
		}
		cuts.xpect_greater_than(500);
	}

	#[beet::test]
	fn keeps_blobs_across_an_open() {
		let flash = flash();
		let mut blobs = open(&flash).unwrap();
		blobs.store_exists().xpect_false();
		blobs.get("scene/a.bsx").unwrap().xpect_none();
		put(&mut blobs, "scene/a.bsx", &body(1, 9000)).unwrap();
		drop(blobs);
		let mut blobs = open(&flash).unwrap();
		blobs.store_exists().xpect_true();
		blobs
			.get("scene/a.bsx")
			.unwrap()
			.unwrap()
			.xpect_eq(body(1, 9000));
		blobs
			.get_range("scene/a.bsx", 4090..4100)
			.unwrap()
			.unwrap()
			.xpect_eq(body(1, 9000)[4090..4100].to_vec());
		let mut pieces = Vec::new();
		blobs
			.read_pieces("scene/a.bsx", |piece| pieces.extend_from_slice(piece))
			.unwrap()
			.xpect_eq(Some(9000));
		pieces.xpect_eq(body(1, 9000));
		flash.illegal_writes().xpect_eq(0);
	}

	#[beet::test]
	fn reading_makes_no_store() {
		let flash = flash();
		let mut blobs = open(&flash).unwrap();
		blobs.list("").unwrap().xpect_empty();
		blobs.remove("a").unwrap().xpect_false();
		flash.image().iter().all(|byte| *byte == 0xff).xpect_true();
	}

	/// A flash refusing a read is no damage, whose message says to remove the
	/// store and so every blob in it.
	#[beet::test]
	fn a_refused_mount_is_not_damage() {
		let flash = flash();
		put(&mut open(&flash).unwrap(), "a", b"kept").unwrap();
		// the header is read, and nothing after it
		flash.refuse_reads_after(1);
		open(&flash)
			.unwrap()
			.get("a")
			.unwrap_err()
			.xpect_eq(FlashStoreError::Flash);
	}

	/// A folder holding one blob at the longest path, whose `..` is longer
	/// than littlefs2 can name.
	#[beet::test]
	fn lists_the_longest_folder() {
		let flash = flash();
		let mut blobs = open(&flash).unwrap();
		let folder = "a".repeat(247);
		let path = format!("{folder}/b");
		put(&mut blobs, &path, b"fits").unwrap();
		drop(blobs);
		let mut blobs = open(&flash).unwrap();
		blobs.list("").unwrap()[0]
			.path
			.clone()
			.xpect_eq(path.clone());
		blobs
			.list_folder(&folder)
			.unwrap()
			.files
			.xpect_eq(vec!["b".to_string()]);
		blobs.remove(&path).unwrap().xpect_true();
	}

	/// A header says a store was made, so one that will not mount is damage,
	/// never a store to format.
	#[beet::test]
	fn leaves_a_damaged_store_alone() {
		let flash = flash();
		put(&mut open(&flash).unwrap(), "a", b"kept").unwrap();
		let mut image = flash.image();
		// both copies of littlefs's superblock
		image[OFFSET as usize + SECTOR..][..2 * SECTOR].fill(0);
		let flash = SimFlash::from_image(image.clone(), 1);
		let mut blobs = open(&flash).unwrap();
		blobs.store_exists().xpect_true();
		let refused = put(&mut blobs, "a", b"new").unwrap_err();
		refused.clone().xpect_eq(FlashStoreError::Damaged);
		blobs.get("a").unwrap_err().xpect_eq(refused);
		(flash.image() == image).xpect_true();
		// asked for, it starts again
		blobs.remove_store().unwrap();
		blobs.store_exists().xpect_false();
		put(&mut blobs, "a", b"new").unwrap();
		blobs.get("a").unwrap().unwrap().xpect_eq(b"new".to_vec());
	}

	#[beet::test]
	fn leaves_another_version_alone() {
		let flash = flash();
		put(&mut open(&flash).unwrap(), "a", b"kept").unwrap();
		let mut image = flash.image();
		let version = OFFSET as usize + 8;
		image[version..][..4].copy_from_slice(&2u32.to_le_bytes());
		image[version + 4..][..4].copy_from_slice(&(!2u32).to_le_bytes());
		let mut blobs = open(&SimFlash::from_image(image, 1)).unwrap();
		blobs
			.get("a")
			.unwrap_err()
			.xpect_eq(FlashStoreError::Format(2));
	}

	#[beet::test]
	fn takes_any_path() {
		let mut blobs = open(&flash()).unwrap();
		for path in ["naïve/日本.txt", "100%25/50%.txt", "a b/%C3"] {
			put(&mut blobs, path, path.as_bytes()).unwrap();
			blobs
				.get(path)
				.unwrap()
				.unwrap()
				.xpect_eq(path.as_bytes().to_vec());
		}
		blobs
			.list("")
			.unwrap()
			.into_iter()
			.map(|blob| blob.path)
			.collect::<Vec<_>>()
			.xpect_eq(vec![
				"100%25/50%.txt".to_string(),
				"a b/%C3".to_string(),
				"naïve/日本.txt".to_string(),
			]);
	}

	#[beet::test]
	fn refuses_a_long_path_by_name() {
		let mut blobs = open(&flash()).unwrap();
		let longest = "a".repeat(249);
		put(&mut blobs, &longest, b"fits").unwrap();
		blobs.list("").unwrap()[0].path.clone().xpect_eq(longest);
		let path = "é".repeat(42);
		put(&mut blobs, &path, b"").unwrap_err().xpect_eq(
			FlashStoreError::PathTooLong {
				path,
				encoded: 252,
				max: 249,
			},
		);
	}

	#[beet::test]
	fn a_blob_is_no_folder() {
		let mut blobs = open(&flash()).unwrap();
		put(&mut blobs, "a", b"blob").unwrap();
		put(&mut blobs, "b/c", b"blob").unwrap();
		for path in ["a/b", "b"] {
			put(&mut blobs, path, b"")
				.unwrap_err()
				.xpect_eq(FlashStoreError::Folder { path: path.into() });
		}
		read_all(&mut blobs).unwrap().len().xpect_eq(2);
	}

	#[beet::test]
	fn a_folder_goes_with_its_last_blob() {
		let mut blobs = open(&flash()).unwrap();
		put(&mut blobs, "a/b/c", b"").unwrap();
		put(&mut blobs, "a/d", b"").unwrap();
		blobs.list_folder("a").unwrap().xpect_eq(FlashFolder {
			folders: vec!["b".into()],
			files: vec!["d".into()],
		});
		blobs.remove("a/b/c").unwrap().xpect_true();
		blobs.list_folder("a").unwrap().folders.xpect_empty();
		blobs.remove("a/d").unwrap().xpect_true();
		// free for a blob of its name
		put(&mut blobs, "a", b"").unwrap();
	}

	#[beet::test]
	fn a_full_store_keeps_what_it_holds() {
		let flash = flash();
		let mut blobs = open(&flash).unwrap();
		let mut model = Model::new();
		let refused = loop {
			let path = format!("fill/{}", model.len());
			let body = body(model.len(), 3000 + model.len() * 7);
			match put(&mut blobs, &path, &body) {
				Ok(()) => model.insert(path, body),
				Err(error) => break error,
			};
		};
		matches!(refused, FlashStoreError::Full { .. }).xpect_true();
		// the blob a refused put would have replaced is the old one
		put(&mut blobs, "fill/0", &body(9, 60_000)).unwrap_err();
		drop(blobs);
		let mut blobs = open(&flash).unwrap();
		(read_all(&mut blobs).unwrap() == model).xpect_true();
		for index in 0..10 {
			blobs.remove(&format!("fill/{index}")).unwrap().xpect_true();
		}
		put(&mut blobs, "fill/after", &body(1, 20_000)).unwrap();
	}

	/// The M5StickS3's, 192 KiB.
	type Small = FlashBlobs<SimFlash, 47>;

	fn small() -> Small {
		let flash = SimFlash::erased(OFFSET as usize + Small::LEN);
		Small::open(flash, OFFSET, Small::LEN as u32).unwrap()
	}

	#[beet::test]
	fn a_small_store_replaces_a_large_blob() {
		let mut blobs = small();
		let mut put = |path: &str, body: &[u8]| {
			async_ext::block_on(blobs.put(path, body, async || {})).unwrap()
		};
		for index in 0..16 {
			put(&format!("small/{index}"), &body(index, 1000));
		}
		// both copies are held until the new one is whole
		put("large", &body(1, 32 * 1024));
		put("large", &body(2, 32 * 1024));
		blobs.list("").unwrap().len().xpect_eq(17);
		(blobs.get("large").unwrap().unwrap() == body(2, 32 * 1024))
			.xpect_true();
		(blobs.get("small/15").unwrap().unwrap() == body(15, 1000))
			.xpect_true();
	}

	/// The root, the blobs' folder and `fill` take a pair of blocks each.
	#[beet::test]
	fn a_small_store_fills_all_but_its_folders() {
		let mut blobs = small();
		(0..)
			.take_while(|index| {
				let body = body(*index, SECTOR);
				async_ext::block_on(blobs.put(
					&format!("fill/{index}"),
					&body,
					async || {},
				))
				.is_ok()
			})
			.count()
			.xpect_eq(47 - 3 * 2);
	}

	#[beet::test]
	fn refuses_another_partition() {
		Blobs::open(flash(), OFFSET, SECTOR as u32)
			.err()
			.unwrap()
			.to_string()
			.as_str()
			.xpect_contains("0x1000 bytes at 0x1000");
	}
}
