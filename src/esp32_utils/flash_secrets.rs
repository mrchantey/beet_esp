//! The board's own secrets, read from its `secrets` flash partition.
//!
//! A firmware build carries no credential: every board's Wi-Fi passphrases and
//! proxy credential live in a partition of its own flash, written by the machine
//! from its sealed secrets document (`beet board/secrets/<role>`, see `main.bsx`), so
//! one image serves every board and no value reaches a build cache.
//! [`Esp32Plugin`](crate::esp32_plugin::Esp32Plugin) reads the partition once
//! at boot into [`BoardSecrets`], and a consumer reads one value as a
//! [`StoredSecret`] ([`BoardSecrets::stored`]), never knowing the provider.
//!
//! ## The partition
//!
//! The `secrets` data partition of the board's flash layout
//! ([`TargetBoard`](crate::board::TargetBoard)'s `PARTITIONS`) holds one
//! [`FlashSecretStore::MAGIC`] header, the body's length as a little-endian
//! `u32`, then the body, a JSON object of label to string value:
//!
//! ```text
//! beetsec1 | len: u32 LE | {"WIFI_SSID":"..","WIFI_PASSWORD":".."}
//! ```
//!
//! An erased partition (every byte `0xFF`) is an empty store, so a board never
//! given secrets boots and refuses only what needs one.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use beet::prelude::*;
use core::future::Future;
use embedded_storage::ReadStorage;
use esp_bootloader_esp_idf::partitions;
use esp_storage::FlashStorage;

/// The board's [`SecretStore`], read from flash at boot: the store every
/// firmware-side secret is read through.
#[derive(Debug, Clone, Resource)]
pub struct BoardSecrets(SecretStore);

impl BoardSecrets {
	/// Secrets a test holds, the JSON object `body` a partition would.
	#[cfg(all(test, feature = "proxy"))]
	pub(crate) fn from_body(body: &str) -> Result<Self> {
		let store = FlashSecretStore::parse_body(body.as_bytes())?;
		Self(SecretStore::new(store)).xok()
	}

	/// The board's store.
	pub fn store(&self) -> &SecretStore { &self.0 }

	/// The record `label` in the board's store, its absence a fault naming
	/// the verb that writes it.
	pub fn stored(&self, label: &str) -> StoredSecret {
		StoredSecret::new(self.0.clone(), SecretRef::new(label)).required(
			format!(
				"write the board's `{label}` with `beet board/secrets/<role>/execute`"
			),
		)
	}

	/// The record `label`, read where no await is to hand, ie a `Startup`
	/// system configuring the radio: the board's store answers from memory,
	/// so its read resolves on the first poll.
	///
	/// ## Errors
	///
	/// Errors when the record is absent, or the store would need to wait.
	pub fn read_now(&self, label: &str) -> Result<SecretValue> {
		let stored = self.stored(label);
		let mut read = core::pin::pin!(stored.get());
		let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
		match read.as_mut().poll(&mut cx) {
			core::task::Poll::Ready(value) => value?.ok_or_else(|| {
				bevyhow!("no `{label}` in {}", stored.describe())
			}),
			core::task::Poll::Pending => bevybail!(
				"{} would wait, read it from an async task",
				stored.describe()
			),
		}
	}
}

/// A read-only [`SecretStoreProvider`] over the board's `secrets` partition,
/// its values read once at boot.
///
/// Unscoped like [`MemorySecretStore`]: [`for_scope`] is the same store.
/// [`Debug`] lists the labels, never a value.
///
/// [`for_scope`]: SecretStoreProvider::for_scope
#[derive(Default, Clone)]
pub struct FlashSecretStore {
	values: Arc<BTreeMap<SmolStr, SmolStr>>,
}

impl core::fmt::Debug for FlashSecretStore {
	fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
		f.debug_struct("FlashSecretStore")
			.field("labels", &self.values.keys().collect::<Vec<_>>())
			.finish()
	}
}

impl FlashSecretStore {
	/// The provider id.
	pub const ID: &'static str = "flash";
	/// The label of the partition holding the secrets.
	pub const PARTITION: &'static str = "secrets";
	/// The bytes opening a written partition.
	pub const MAGIC: &'static [u8; 8] = b"beetsec1";

	/// Read the board's partition, an erased one an empty store.
	///
	/// ## Errors
	///
	/// Errors when the partition table has no `secrets` partition, or the
	/// partition holds a header over a malformed body.
	pub fn load(flash: &mut FlashStorage<'static>) -> Result<Self> {
		let (offset, partition_len) = find_partition(flash, Self::PARTITION)?;
		let mut header = [0u8; 12];
		flash
			.read(offset, &mut header)
			.map_err(|err| bevyhow!("reading the secrets header: {err:?}"))?;
		if header.iter().all(|byte| *byte == 0xFF) {
			return Ok(Self::default());
		}
		let len = Self::body_len(&header, partition_len)?;
		let mut body = vec![0u8; len];
		flash
			.read(offset + header.len() as u32, &mut body)
			.map_err(|err| bevyhow!("reading the secrets body: {err:?}"))?;
		Self::parse_body(&body)
	}

	/// The body length a header declares, checked against the partition.
	fn body_len(header: &[u8; 12], partition_len: u32) -> Result<usize> {
		if &header[..8] != Self::MAGIC {
			bevybail!("the secrets partition holds no `beetsec1` header");
		}
		let len =
			u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
		if len + header.len() as u32 > partition_len {
			bevybail!(
				"the secrets body ({len} bytes) overruns its partition ({partition_len} bytes)"
			);
		}
		Ok(len as usize)
	}

	/// A store holding the labels of a JSON object body.
	fn parse_body(body: &[u8]) -> Result<Self> {
		let text = core::str::from_utf8(body)
			.map_err(|_| bevyhow!("the secrets body is not utf-8"))?;
		let Value::Map(map) = Value::parse_json(text)? else {
			bevybail!("the secrets body is not a JSON object");
		};
		let mut values = BTreeMap::new();
		for (label, value) in map.iter() {
			let Value::Str(value) = value else {
				bevybail!("the secret `{label}` is not a string");
			};
			values.insert(SmolStr::new(label), value.clone());
		}
		Self {
			values: Arc::new(values),
		}
		.xok()
	}

	fn read_only(&self, secret: &SecretRef) -> BevyError {
		bevyhow!(
			"{} is read-only on the board: write it from a machine with `beet board/secrets/<role>/execute`",
			self.address(secret)
		)
	}
}

impl SecretStoreProvider for FlashSecretStore {
	fn box_clone(&self) -> Box<dyn SecretStoreProvider> {
		Box::new(self.clone())
	}

	fn id(&self) -> &'static str { Self::ID }

	fn scope(&self) -> &SecretScope {
		static ROOT: SecretScope = SecretScope::ROOT;
		&ROOT
	}

	fn for_scope(
		&self,
		_scope: &SecretScope,
	) -> Result<Box<dyn SecretStoreProvider>> {
		Ok(self.box_clone())
	}

	fn address(&self, secret: &SecretRef) -> SmolStr {
		format!("flash#{}", secret.label()).into()
	}

	fn get(
		&self,
		secret: SecretRef,
	) -> SendBoxedFuture<Result<Option<String>>> {
		let value = self
			.values
			.get(secret.label())
			.map(|value| value.to_string());
		Box::pin(async move { value.xok() })
	}

	fn create(
		&self,
		secret: SecretRef,
		_value: SmolStr,
		_meta: SecretMeta,
	) -> SendBoxedFuture<Result> {
		let err = self.read_only(&secret);
		Box::pin(async move { Err(err) })
	}

	fn overwrite(
		&self,
		secret: SecretRef,
		_value: SmolStr,
		_meta: SecretMeta,
	) -> SendBoxedFuture<Result> {
		let err = self.read_only(&secret);
		Box::pin(async move { Err(err) })
	}

	fn list(&self) -> SendBoxedFuture<Result<Vec<SecretEntry>>> {
		let entries = self
			.values
			.keys()
			.map(|label| {
				let secret = SecretRef::new(label.clone());
				SecretEntry {
					address: self.address(&secret),
					secret,
					note: None,
					modified: None,
					roll: None,
				}
			})
			.collect::<Vec<_>>();
		Box::pin(async move { entries.xok() })
	}

	fn delete(
		&self,
		secrets: Vec<SecretRef>,
	) -> SendBoxedFuture<Result<Vec<SecretRef>>> {
		let err = secrets
			.first()
			.map(|secret| self.read_only(secret))
			.unwrap_or_else(|| bevyhow!("nothing to delete"));
		Box::pin(async move { Err(err) })
	}
}

/// Where the partition named `label` starts in the board's flash, and its
/// length.
///
/// ## Errors
///
/// Errors when the table cannot be read or names no such partition.
pub(crate) fn find_partition(
	flash: &mut FlashStorage<'static>,
	label: &str,
) -> Result<(u32, u32)> {
	let mut table = [0u8; partitions::PARTITION_TABLE_MAX_LEN];
	partitions::read_partition_table(flash, &mut table)
		.map_err(|err| bevyhow!("reading the partition table: {err:?}"))?
		.iter()
		.find(|entry| entry.label_as_str() == label)
		.map(|entry| (entry.offset(), entry.len()))
		.ok_or_else(|| {
			bevyhow!(
				"no `{label}` partition: flash a firmware built for this board"
			)
		})
}

/// Read the board's secrets into [`BoardSecrets`], an unreadable partition
/// an empty store and one error raised, so the board still boots.
pub(crate) fn insert_board_secrets(
	world: &mut World,
	flash: &mut FlashStorage<'static>,
) {
	let store = FlashSecretStore::load(flash).unwrap_or_else(|err| {
		world.handle_command_error::<FlashSecretStore>(bevyhow!(
			"loading the board's secrets: {err}"
		));
		default()
	});
	info!("board secrets: {:?}", store);
	world.insert_resource(BoardSecrets(SecretStore::new(store)));
}

#[cfg(test)]
mod test {
	use super::*;

	#[beet::test]
	fn parses_a_body() {
		let store = FlashSecretStore::parse_body(
			br#"{"WIFI_SSID":"net","WIFI_PASSWORD":"pass"}"#,
		)
		.unwrap();
		store
			.values
			.get("WIFI_SSID")
			.cloned()
			.xpect_eq(Some("net".into()));
		store.values.len().xpect_eq(2);
	}

	#[beet::test]
	fn refuses_a_foreign_header() {
		FlashSecretStore::body_len(&[0; 12], 4096)
			.unwrap_err()
			.to_string()
			.xpect_contains("no `beetsec1` header");
	}

	#[beet::test]
	fn refuses_an_overrun() {
		let mut header = [0u8; 12];
		header[..8].copy_from_slice(FlashSecretStore::MAGIC);
		header[8..].copy_from_slice(&5000u32.to_le_bytes());
		FlashSecretStore::body_len(&header, 4096)
			.unwrap_err()
			.to_string()
			.xpect_contains("overruns");
	}
}
