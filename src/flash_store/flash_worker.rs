//! The one owner of the board's flash store, answering each [`FlashStore`]
//! over a bridge: littlefs holds raw pointers and is not `Send`, and a write
//! outlasts the frame that asked for it.
use super::engine::FlashBlob;
use super::engine::FlashBlobs;
use super::engine::FlashFolder;
use super::error::FlashStoreError;
use super::error::FlashStoreResult;
use crate::esp32_utils::async_bridge::AsyncBridge;
use crate::esp32_utils::async_bridge::Exchange;
use beet::exports::bytes::Bytes;
use beet::prelude::*;
use core::ops::Range;
use embedded_storage::nor_flash::NorFlash;
use md5::Digest;

/// What a [`FlashStore`] asks of the flash, each path in the whole store.
pub(super) enum FlashJob {
	StoreExists,
	CreateStore,
	RemoveStore,
	Insert(FwdPath, Bytes, BlobCondition),
	Get(FwdPath, Range<u64>),
	Size(FwdPath),
	Stat(FwdPath),
	Remove(FwdPath, BlobCondition),
	List(FwdPath),
	Stats(FwdPath),
	ListFolder(FwdPath),
}

/// What the flash answers a [`FlashJob`].
pub(super) enum FlashAnswer {
	Done,
	Found(bool),
	Body(Option<Bytes>),
	Size(Option<u64>),
	Stat(Option<BlobStat>),
	Blobs(Vec<FlashBlob>),
	Stats(Vec<(String, BlobStat)>),
	Folder(FlashFolder),
}

/// Every [`FlashStore`]'s way to the worker, a job past its depth waiting for
/// room.
pub(super) static BRIDGE: AsyncBridge<FlashJob, Result<FlashAnswer>, 4> =
	AsyncBridge::new();

/// Answer the bridge from `blobs` for as long as the board runs, each job with
/// the error where they could not be opened.
pub(super) async fn run<Flash: 'static + NorFlash, const BLOCKS: usize>(
	mut blobs: FlashStoreResult<FlashBlobs<Flash, BLOCKS>>,
) {
	loop {
		let exchange: Exchange<_, _> = BRIDGE.recv().await;
		let (job, reply) = exchange.split();
		reply.send(match &mut blobs {
			Ok(blobs) => answer(blobs, job).await,
			Err(error) => Err(error.clone().into()),
		});
	}
}

async fn answer<Flash: 'static + NorFlash, const BLOCKS: usize>(
	blobs: &mut FlashBlobs<Flash, BLOCKS>,
	job: FlashJob,
) -> Result<FlashAnswer> {
	match job {
		FlashJob::StoreExists => FlashAnswer::Found(blobs.store_exists()),
		FlashJob::CreateStore => {
			if blobs.store_exists() {
				bevybail!("the store on flash is already there");
			}
			blobs.create_store()?;
			FlashAnswer::Done
		}
		FlashJob::RemoveStore => {
			if !blobs.store_exists() {
				bevybail!("there is no store on flash");
			}
			blobs.remove_store()?;
			FlashAnswer::Done
		}
		FlashJob::Insert(path, body, condition) => {
			check(blobs, &path, &condition)?;
			blobs
				.put(path.as_str(), &body, embassy_futures::yield_now)
				.await?;
			FlashAnswer::Done
		}
		FlashJob::Get(path, range) => FlashAnswer::Body(
			blobs.get_range(path.as_str(), range)?.map(Bytes::from),
		),
		FlashJob::Size(path) => FlashAnswer::Size(blobs.size(path.as_str())?),
		FlashJob::Stat(path) => FlashAnswer::Stat(stat(blobs, path.as_str())?),
		FlashJob::Remove(path, condition) => {
			check(blobs, &path, &condition)?;
			FlashAnswer::Found(blobs.remove(path.as_str())?)
		}
		FlashJob::List(path) => FlashAnswer::Blobs(blobs.list(path.as_str())?),
		FlashJob::Stats(path) => {
			let mut stats = Vec::new();
			for blob in blobs.list(path.as_str())? {
				if let Some(stat) = stat(blobs, &blob.path)? {
					stats.push((blob.path, stat));
				}
				// a digest reads the whole blob, so a frame may run between
				embassy_futures::yield_now().await;
			}
			FlashAnswer::Stats(stats)
		}
		FlashJob::ListFolder(path) => {
			FlashAnswer::Folder(blobs.list_folder(path.as_str())?)
		}
	}
	.xok()
}

/// Refuse a write whose `condition` does not hold of the blob at `path`, read
/// only where the condition asks.
fn check<Flash: 'static + NorFlash, const BLOCKS: usize>(
	blobs: &mut FlashBlobs<Flash, BLOCKS>,
	path: &FwdPath,
	condition: &BlobCondition,
) -> Result {
	let found = match condition {
		BlobCondition::Any => None,
		_ => stat(blobs, path.as_str())?
			.and_then(|stat| stat.md5)
			.map(BlobVersion::new),
	};
	BlobConflict::check(condition, path, found.as_ref())
}

/// The stat of the blob at `path`, digested as it is read.
fn stat<Flash: 'static + NorFlash, const BLOCKS: usize>(
	blobs: &mut FlashBlobs<Flash, BLOCKS>,
	path: &str,
) -> Result<Option<BlobStat>, FlashStoreError> {
	let mut hasher = md5::Md5::new();
	let size = blobs.read_pieces(path, |piece| hasher.update(piece))?;
	Ok(size.map(|size| BlobStat {
		size,
		md5: Some(digest_ext::to_hex(hasher.finalize().as_slice()).into()),
	}))
}

/// The board's `store` partition, opened and answered on `spawner`.
#[cfg(feature = "device")]
mod board {
	use super::super::flash_store::FlashStore;
	use super::super::partition::PartitionTable;
	use super::*;
	use crate::board::TargetBoard;
	use crate::esp32_utils::async_bridge::spawn_driver;
	use crate::esp32_utils::flash_secrets::find_partition;
	use esp_storage::FlashStorage;

	/// The partition's length, as the board's layout declares it.
	const LEN: usize = PartitionTable::new(TargetBoard::PARTITIONS)
		.len_of(FlashStore::PARTITION);
	/// The sectors under the header's.
	const BLOCKS: usize = LEN / super::super::engine::SECTOR - 1;

	/// Own `flash` for as long as the board runs, answering every
	/// [`FlashStore`]. Where the store cannot be opened each answers why, so
	/// the board still boots.
	pub(crate) fn spawn_flash_store(
		spawner: embassy_executor::Spawner,
		mut flash: FlashStorage<'static>,
	) {
		let blobs = find_partition(&mut flash, FlashStore::PARTITION)
			.map_err(|_| FlashStoreError::NoPartition)
			.and_then(|(offset, len)| {
				FlashBlobs::<_, BLOCKS>::open(flash, offset, len)
			});
		match &blobs {
			Ok(_) => info!("flash store: {} KiB", LEN / 1024),
			Err(error) => error!("flash store: {error}"),
		}
		spawn_driver(spawner, run(blobs));
	}
}
#[cfg(feature = "device")]
pub(crate) use board::spawn_flash_store;

#[cfg(test)]
mod test {
	use super::super::flash_store::FlashStore;
	#[cfg(not(feature = "device"))]
	use super::super::sim::SimFlash;
	use super::*;

	/// One test, the bridge being every store's: beet's own suite, then what is
	/// this store's alone.
	async fn suite() {
		store_test::run(FlashStore::new()).await;
		scopes_a_subfolder().await;
		waits_for_room().await;
	}

	/// Over the board's own partition, which it empties.
	#[cfg(feature = "device")]
	#[beet::test]
	async fn is_a_blob_store() { suite().await; }

	/// Over a simulated flash, small enough to fill.
	#[cfg(not(feature = "device"))]
	#[beet::test]
	async fn is_a_blob_store() {
		use beet::exports::futures_lite::future;
		let blobs = FlashBlobs::<_, 63>::open(
			SimFlash::erased(FlashBlobs::<SimFlash, 63>::LEN),
			0,
			FlashBlobs::<SimFlash, 63>::LEN as u32,
		);
		future::or(run(blobs), async {
			suite().await;
			refuses_by_name().await;
		})
		.await;
	}

	async fn scopes_a_subfolder() {
		let store =
			BlobStore::new(FlashStore::new().with_subfolder(fwd_path!("app")));
		let path = fwd_path!("scene.bsx");
		store.insert(&path, "scene").await.unwrap();
		let whole = BlobStore::new(FlashStore::new());
		whole
			.list()
			.await
			.unwrap()
			.xpect_eq(vec![fwd_path!("app/scene.bsx")]);
		store.list().await.unwrap().xpect_eq(vec![path.clone()]);
		store.list_stats().await.unwrap().len().xpect_eq(1);
		store.remove(&path).await.unwrap();
	}

	/// More at once than the bridge holds.
	async fn waits_for_room() {
		let store = BlobStore::new(FlashStore::new());
		let entries = (0..20)
			.map(|index| {
				let path = FwdPath::new(format!("many/{index}")).unwrap();
				(path, Bytes::from(format!("body {index}")))
			})
			.collect::<Vec<_>>();
		store.insert_many(entries).await.unwrap();
		store.list().await.unwrap().len().xpect_eq(20);
		store.remove_folder(&fwd_path!("many")).await.unwrap();
		store.list().await.unwrap().xpect_empty();
	}

	#[cfg(not(feature = "device"))]
	async fn refuses_by_name() {
		let store = BlobStore::new(FlashStore::new());
		let path = fwd_path!("big.bin");
		store
			.insert(&path, vec![7u8; 400_000])
			.await
			.unwrap_err()
			.to_string()
			.xpect_contains("too full for `big.bin`");
		store.exists(&path).await.unwrap().xpect_false();
	}
}
