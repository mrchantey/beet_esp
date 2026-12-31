//! A board whose entity is its display: what a page on any of them needs, each
//! board adding its own rules and parts.
use super::*;
use crate::esp32_utils::frame_pace::FramePace;
use beet::exports::bevy::reflect::GetTypeRegistration;
use beet::prelude::material::classes;
use core::marker::PhantomData;
use core::time::Duration;

/// A board declared by an entity that is its display, the surface of every
/// document beneath it, so `<Board><HttpServer ..></Board>` shows each scene
/// pushed to that server. [`DisplayBoardPlugin`] assembles each one added.
pub trait DisplayBoard: Component + GetTypeRegistration {
	/// The board's display.
	fn display() -> SpiPixelDisplay;

	/// The rules the board ships, set on its display so they reach the
	/// documents it shows and no other surface's, ie the bindings of its
	/// buttons over the [`page_rules`] every display has.
	fn rules() -> RuleSet { page_rules() }

	/// Gives `board` the rest of its parts, ie its power chip and buttons as
	/// its children.
	fn assemble(world: &mut World, board: Entity);
}

/// The rules of a page on a board's display: one longer than it scrolls.
pub fn page_rules() -> RuleSet {
	RuleSet::default().with_rule(
		Rule::new()
			.with_selector(Selector::class(classes::PAGE))
			.with_origin(RuleOrigin::UserAgent)
			.with_value(properties::OverflowYProp, Overflow::Auto),
	)
}

/// Assembles each `B` added, its frames coming when a press, a finger, a
/// request or a timer moves the page.
pub struct DisplayBoardPlugin<B>(PhantomData<fn() -> B>);

impl<B> Default for DisplayBoardPlugin<B> {
	fn default() -> Self { Self(PhantomData) }
}

impl<B: DisplayBoard> Plugin for DisplayBoardPlugin<B> {
	fn build(&self, app: &mut App) {
		app.insert_resource(FramePace::Reactive(Duration::from_millis(100)))
			.register_type::<B>()
			.add_observer(assemble_board::<B>);
	}
}

/// Observer: assembles each `B` added outside an [`Inert`] tree, ie a load
/// check, which claims no hardware.
fn assemble_board<B: DisplayBoard>(ev: On<Add<B>>, mut commands: Commands) {
	let board = ev.entity;
	// asked once the command applies, so the tree is whole
	commands.queue(move |world: &mut World| {
		if Inert::holds(world, board) {
			return;
		}
		world.entity_mut(board).insert(display_parts(
			board,
			B::display(),
			B::rules(),
		));
		B::assemble(world, board);
	});
}

/// What makes `board` the surface of the page beneath it.
fn display_parts(
	board: Entity,
	display: SpiPixelDisplay,
	rules: RuleSet,
) -> impl Bundle {
	(
		PixelBuffer::new(display.size, PixelFormat::Rgb565),
		display,
		SurfaceRef(board),
		rules,
		RevealClaims,
		// the page's rules reach an element, its overflow among them
		Element::new("body"),
		Classes::new([classes::PAGE]),
	)
}
