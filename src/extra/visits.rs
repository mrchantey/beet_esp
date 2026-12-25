//! The visit counter the net examples serve, a count kept on its route.
use beet::prelude::*;

extern crate alloc;

/// The requests a [`CountVisit`] route has served.
#[derive(Debug, Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
pub struct Visits(pub u32);

/// Counts each request in its entity's [`Visits`], answering
/// `you are visitor #<n>`.
///
/// ```xml
/// <Route path="count" {CountVisit}/>
/// ```
#[action(exchange)]
#[derive(Debug, Default, Clone, Component, Reflect)]
#[reflect(Component, Default)]
#[require(Visits)]
pub fn CountVisit(
	cx: In<ActionContext<RequestParts>>,
	mut visits: Query<&mut Visits>,
) -> Result<Response> {
	let mut visits = visits.get_mut(cx.id())?;
	visits.0 += 1;
	info!("visit #{} -> {}", visits.0, cx.input.path_string().as_str());
	Response::ok_text(alloc::format!("you are visitor #{}\n", visits.0)).xok()
}
