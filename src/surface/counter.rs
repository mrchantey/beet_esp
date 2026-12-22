//! A counter, a document authored in Rust: a count, a button adding to it
//! claiming [`PrimaryInput`], one taking away claiming [`SecondaryInput`], and
//! a shape, so a board's two buttons drive it through its own bindings.
use beet::prelude::style::Length;
use beet::prelude::style::properties::Height;
use beet::prelude::style::properties::Width;
use beet::prelude::*;

/// The counter's behavior: a [`CountButton`]'s activation moves the
/// [`Count`] it shows, and its shape's size.
pub struct CounterPlugin;

impl Plugin for CounterPlugin {
	fn build(&self, app: &mut App) {
		app.add_observer(step_count)
			.world_mut()
			.global_mut()
			.get_or_init::<RuleSet>()
			.extend_rules([Rule::class(SHAPE)
				.with_value(Width, Length::Px(48.))
				.with_value(Height, Length::Px(48.))]);
	}
}

/// The class sizing the counter's shape.
const SHAPE: &str = "counter-shape";

/// The count an element shows as its text.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct Count(pub i32);

/// A button moving the [`Count`] by its step when activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Component, Reflect)]
#[reflect(Component)]
pub struct CountButton(pub i32);

/// The counter: its count starts at zero, front to add and side to take
/// away on a board whose bindings say so.
pub fn counter() -> impl Bundle {
	let add = InlineTokens::default()
		.with(Activate, PrimaryInput)
		.expect("activate holds a binding, as `PrimaryInput` does");
	let take_away = InlineTokens::default()
		.with(Activate, SecondaryInput)
		.expect("activate holds a binding, as `SecondaryInput` does");
	rsx! {
		<main>
			<h2>"Count"</h2>
			<p {Count(0)}>"0"</p>
			<button class="btn-filled" {(CountButton(1), add)}>"+"</button>
			<button class="btn-outlined" {(CountButton(-1), take_away)}>"-"</button>
			<svg class=SHAPE viewBox="0 0 10 10">
				<circle cx="5" cy="5" r="4" fill="#006C4F"/>
			</svg>
		</main>
	}
}

/// Moves the [`Count`] by the step of the [`CountButton`] released, and
/// writes it as the count's text.
fn step_count(
	ev: On<PointerUp>,
	buttons: Query<&CountButton>,
	mut counts: Query<(&mut Count, &Children)>,
	mut texts: Query<&mut Value>,
) {
	let Ok(step) = buttons.get(ev.event_target()) else {
		return;
	};
	for (mut count, children) in counts.iter_mut() {
		count.0 += step.0;
		for child in children.iter() {
			if let Ok(mut text) = texts.get_mut(child) {
				*text = Value::str(alloc::format!("{}", count.0));
			}
		}
	}
}
