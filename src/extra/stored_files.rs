//! The routes the flash store example serves: a store's blobs over HTTP, and
//! the board's boots counted in it.
use beet::prelude::*;
use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering;

/// The blobs of the nearest [`BlobStore`] beneath the route's path: `PUT`
/// writes one, `GET` reads it, `DELETE` removes it, and a `GET` of the route
/// itself lists them a path a line.
///
/// Anyone who reaches the route may write, so it is an example's and no
/// product's.
///
/// ```xml
/// <Route path="files" {StoredFiles}/>
/// ```
#[action]
#[derive(Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
pub async fn StoredFiles(
	/// The blob's path, the whole store when absent.
	#[param(path, rest)]
	file_path: Option<FwdPath>,
	cx: ActionContext<Request>,
) -> Result<Response> {
	let store = nearest_store(&cx.caller).await?;
	let path = file_path.unwrap_or_default();
	let method = *cx.input.method();
	match method {
		HttpMethod::Get if path.is_empty() => {
			let mut listing = String::new();
			for path in store.list().await? {
				listing.push_str(path.as_str());
				listing.push('\n');
			}
			Response::ok_text(listing).xok()
		}
		HttpMethod::Get => {
			let media = store.get_media(&path).await?;
			Response::ok().with_media(media).xok()
		}
		HttpMethod::Put if !path.is_empty() => {
			let body = cx.input.into_parts().1.into_bytes().await?;
			store.insert(&path, body).await?;
			Response::from_status(StatusCode::NO_CONTENT).xok()
		}
		HttpMethod::Delete if !path.is_empty() => {
			store.remove(&path).await?;
			Response::from_status(StatusCode::NO_CONTENT).xok()
		}
		_ => Err(HttpError::new(
			StatusCode::METHOD_NOT_ALLOWED,
			format!("`{method}` is not for `/{path}`"),
		)
		.into()),
	}
}

/// Counts the board's boots in the blob `boots` of the nearest [`BlobStore`],
/// each on its first request, answering `boot #<n>`.
///
/// ```xml
/// <Route path="boots" {CountBoot}/>
/// ```
#[action]
#[derive(Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
pub async fn CountBoot(cx: ActionContext<Request>) -> Result<Response> {
	/// Whether this boot is in the count.
	static COUNTED: AtomicBool = AtomicBool::new(false);
	let store = nearest_store(&cx.caller).await?;
	let path = fwd_path!("boots");
	let mut boots = match store.exists(&path).await? {
		true => core::str::from_utf8(&store.get(&path).await?)?
			.trim()
			.parse::<u32>()?,
		false => 0,
	};
	if !COUNTED.swap(true, Ordering::Relaxed) {
		boots += 1;
		if let Err(error) = store.insert(&path, boots.to_string()).await {
			COUNTED.store(false, Ordering::Relaxed);
			return Err(error);
		}
	}
	Response::ok_text(format!("boot #{boots}\n")).xok()
}

async fn nearest_store(caller: &AsyncEntity) -> Result<BlobStore> {
	caller
		.with_state::<AncestorQuery<&BlobStore>, _>(|entity, query| {
			query.get(entity).cloned()
		})
		.await?
}
