//! The board's boots counted in its store, for the flash store example.
use beet::prelude::*;
use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering;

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
	let store = StoreRef::nearest::<BlobStore>(&cx.caller).await?;
	let path = fwd_path!("boots");
	let mut boots = match store.try_get(&path).await? {
		Some(count) => core::str::from_utf8(&count)?.trim().parse::<u32>()?,
		None => 0,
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
