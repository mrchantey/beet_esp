//! [`FlashStore`], the board's own flash as a beet [`BlobProvider`].
use super::flash_worker::BRIDGE;
use super::flash_worker::FlashAnswer;
use super::flash_worker::FlashJob;
use beet::exports::bytes::Bytes;
use beet::prelude::*;
use core::ops::Range;

/// A [`BlobStore`] on the board's own flash, in the `store` partition of its
/// layout: what it holds outlives a reset, a power cut and a new firmware.
///
/// Every store of a board is the one partition, told apart by
/// [`subfolder`](Self::with_subfolder). It is made by its first write.
///
/// ## Writes
///
/// A blob is replaced whole or not at all, whenever the power goes. Its bytes
/// are held in memory while they are written, about 40 ms a sector during which
/// the board does nothing else, then a frame may run before the next.
///
/// ## Damage
///
/// A store that will not mount is never made afresh: each use of it errors, and
/// [`store_remove`](StoreBackend::store_remove) starts it again.
#[derive(Debug, Default, Clone, Component, Reflect)]
#[reflect(Default, Component)]
#[component(on_insert = BlobStore::on_insert::<Self>)]
pub struct FlashStore {
	/// The folder each path is within, the whole store for none.
	#[reflect(default)]
	subfolder: Option<FwdPath>,
}

impl FlashStore {
	/// The label of the partition holding the store.
	pub const PARTITION: &'static str = "store";

	/// Files are taken whole, and any the partition has room for: the store
	/// refuses the rest itself, as full.
	const FILES: WholeFiles = WholeFiles::up_to(u32::MAX as u64);

	/// The board's store.
	pub fn new() -> Self { Self::default() }

	/// This store within `subfolder` of the whole.
	pub fn with_subfolder(mut self, subfolder: impl Into<FwdPath>) -> Self {
		self.subfolder = Some(subfolder.into());
		self
	}

	/// The path in the whole store of `path` in this one.
	fn key(&self, path: &FwdPath) -> FwdPath {
		match &self.subfolder {
			Some(subfolder) => subfolder.join(path),
			None => path.clone(),
		}
	}

	/// Hand `job` to the flash's worker and `read` its answer.
	fn ask<T: 'static + Send>(
		job: FlashJob,
		read: impl 'static + Send + FnOnce(FlashAnswer) -> Option<T>,
	) -> SendBoxedFuture<Result<T>> {
		Box::pin(async move {
			read(BRIDGE.call_waiting(job).await?)
				.ok_or_else(|| bevyhow!("the flash answered another question"))
		})
	}

	fn done(job: FlashJob) -> SendBoxedFuture<Result> {
		Self::ask(job, |answer| match answer {
			FlashAnswer::Done => Some(()),
			_ => None,
		})
	}

	/// `found` by its paths within `folder`.
	fn relative<T>(
		found: Vec<(String, T)>,
		folder: &FwdPath,
	) -> Result<Vec<(FwdPath, T)>> {
		found
			.into_iter()
			.filter_map(|(path, value)| {
				FwdPath::new(&path)
					.map(|path| Some((path.strip_prefix(folder)?, value)))
					.transpose()
			})
			.collect()
	}
}

impl StoreBackend for FlashStore {
	fn id(&self) -> &'static str { "flash" }

	fn describe(&self) -> String {
		match &self.subfolder {
			Some(subfolder) => format!("flash:{}/{subfolder}", Self::PARTITION),
			None => self.root_key().to_string(),
		}
	}

	fn region(&self) -> Option<String> { None }

	fn store_exists(&self) -> SendBoxedFuture<Result<bool>> {
		Self::ask(FlashJob::StoreExists, |answer| match answer {
			FlashAnswer::Found(found) => Some(found),
			_ => None,
		})
	}

	fn store_create(&self) -> SendBoxedFuture<Result> {
		Self::done(FlashJob::CreateStore)
	}

	fn store_remove(&self) -> SendBoxedFuture<Result> {
		Self::done(FlashJob::RemoveStore)
	}
}

impl BlobProvider for FlashStore {
	fn box_clone(&self) -> Box<dyn BlobProvider> { Box::new(self.clone()) }

	fn with_subfolder(&self, path: FwdPath) -> Box<dyn BlobProvider> {
		Box::new(Self {
			subfolder: Some(self.key(&path)),
		})
	}

	fn base(&self) -> Box<dyn BlobProvider> { Box::new(Self::new()) }

	fn root_key(&self) -> SmolStr {
		format!("flash:{}", Self::PARTITION).into()
	}

	fn subfolder(&self) -> FwdPath {
		self.subfolder.clone().unwrap_or_default()
	}

	fn insert(&self, path: &FwdPath, body: Bytes) -> SendBoxedFuture<Result> {
		let write = self.insert_if(path, body, BlobCondition::Any);
		Box::pin(async move { write.await.map(|_| ()) })
	}

	fn insert_from(
		&self,
		path: &FwdPath,
		source: BlobSource,
	) -> SendBoxedFuture<Result> {
		Self::FILES.insert_from(self, path, source)
	}

	fn list(&self) -> SendBoxedFuture<Result<Vec<FwdPath>>> {
		let folder = self.subfolder();
		let blobs =
			Self::ask(FlashJob::List(folder.clone()), |answer| match answer {
				FlashAnswer::Blobs(blobs) => Some(blobs),
				_ => None,
			});
		Box::pin(async move {
			let found = blobs
				.await?
				.into_iter()
				.map(|blob| (blob.path, ()))
				.collect();
			Self::relative(found, &folder)?
				.into_iter()
				.map(|(path, _)| path)
				.collect::<Vec<_>>()
				.xok()
		})
	}

	fn list_folder(
		&self,
		path: &FwdPath,
	) -> SendBoxedFuture<Result<BlobFolder>> {
		Self::ask(FlashJob::ListFolder(self.key(path)), |answer| {
			let FlashAnswer::Folder(folder) = answer else {
				return None;
			};
			let names = |names: Vec<String>| {
				names.into_iter().map(SmolStr::from).collect()
			};
			Some(BlobFolder {
				folders: names(folder.folders),
				files: names(folder.files),
			})
		})
	}

	fn get(&self, path: &FwdPath) -> SendBoxedFuture<Result<Bytes>> {
		self.get_range(path, 0..u64::MAX)
	}

	fn get_range(
		&self,
		path: &FwdPath,
		range: Range<u64>,
	) -> SendBoxedFuture<Result<Bytes>> {
		let key = self.key(path);
		let body =
			Self::ask(
				FlashJob::Get(key.clone(), range),
				|answer| match answer {
					FlashAnswer::Body(body) => Some(body),
					_ => None,
				},
			);
		Box::pin(async move {
			body.await?.ok_or_else(|| BlobStore::not_found(&key))
		})
	}

	fn exists(&self, path: &FwdPath) -> SendBoxedFuture<Result<bool>> {
		let size = self.size(path);
		Box::pin(async move { size.await?.is_some().xok() })
	}

	fn size(&self, path: &FwdPath) -> SendBoxedFuture<Result<Option<u64>>> {
		Self::ask(FlashJob::Size(self.key(path)), |answer| match answer {
			FlashAnswer::Size(size) => Some(size),
			_ => None,
		})
	}

	fn remove(&self, path: &FwdPath) -> SendBoxedFuture<Result> {
		let key = self.key(path);
		let job = FlashJob::Remove(key.clone(), BlobCondition::Any);
		let removed = Self::ask(job, |answer| match answer {
			FlashAnswer::Found(found) => Some(found),
			_ => None,
		});
		Box::pin(async move {
			match removed.await? {
				true => Ok(()),
				false => Err(BlobStore::not_found(&key)),
			}
		})
	}

	fn conditional_writes(&self) -> bool { true }

	fn get_versioned(
		&self,
		path: &FwdPath,
	) -> SendBoxedFuture<Result<Option<(Bytes, BlobVersion)>>> {
		let job = FlashJob::Get(self.key(path), 0..u64::MAX);
		Self::ask(job, |answer| {
			let FlashAnswer::Body(body) = answer else {
				return None;
			};
			Some(body.map(|body| {
				let version = BlobVersion::of(&body);
				(body, version)
			}))
		})
	}

	fn version(
		&self,
		path: &FwdPath,
	) -> SendBoxedFuture<Result<Option<BlobVersion>>> {
		let stat = self.stat(path);
		Box::pin(async move {
			stat.await?
				.and_then(|stat| stat.md5)
				.map(BlobVersion::new)
				.xok()
		})
	}

	/// Checked and written as one job, which no other is between.
	fn insert_if(
		&self,
		path: &FwdPath,
		body: Bytes,
		condition: BlobCondition,
	) -> SendBoxedFuture<Result<BlobVersion>> {
		let version = BlobVersion::of(&body);
		let write =
			Self::done(FlashJob::Insert(self.key(path), body, condition));
		Box::pin(async move { write.await.map(|_| version) })
	}

	fn remove_if(
		&self,
		path: &FwdPath,
		condition: BlobCondition,
	) -> SendBoxedFuture<Result> {
		Self::ask(FlashJob::Remove(self.key(path), condition), |answer| {
			match answer {
				FlashAnswer::Found(_) => Some(()),
				_ => None,
			}
		})
	}

	/// Digested on the board as it is read, the blob never held.
	fn stat(
		&self,
		path: &FwdPath,
	) -> SendBoxedFuture<Result<Option<BlobStat>>> {
		Self::ask(FlashJob::Stat(self.key(path)), |answer| match answer {
			FlashAnswer::Stat(stat) => Some(stat),
			_ => None,
		})
	}

	fn list_stats(&self) -> SendBoxedFuture<Result<Vec<(FwdPath, BlobStat)>>> {
		let folder = self.subfolder();
		let stats =
			Self::ask(FlashJob::Stats(folder.clone()), |answer| match answer {
				FlashAnswer::Stats(stats) => Some(stats),
				_ => None,
			});
		Box::pin(async move { Self::relative(stats.await?, &folder) })
	}

	fn public_url(
		&self,
		_path: &FwdPath,
	) -> SendBoxedFuture<Result<Option<String>>> {
		Box::pin(async { None.xok() })
	}
}
