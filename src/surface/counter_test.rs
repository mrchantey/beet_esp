//! The counter beet's site serves, shown on a board: what each board with a
//! display tests its controls on.
use super::*;
use crate::esp32_utils::async_utils::install_async_spawner;
use crate::scene::prelude::EspScenePlugin;
use beet::exports::bevy::math::IRect;
use beet::exports::bevy::math::IVec2;
use beet::exports::bevy::time::TimePlugin;
use core::time::Duration;

/// beet's counter, the document its site serves, as the one pushed.
const COUNTER: &str =
	include_str!("../../../beet/site/routes/docs/design/counter.bsx");

/// The board `T` showing nothing, its display up. Claims the board's hardware,
/// so one test holds it.
pub fn board<T: Component + Default>(plugin: impl Plugin) -> (App, Entity) {
	let mut app = App::new();
	app.add_plugins((TimePlugin, EspScenePlugin, plugin))
		.install_types::<RecordPlugin>();
	install_async_spawner(&mut app);
	app.add_plugins(StageTimes);
	let board = app.world_mut().spawn(T::default()).id();
	app.world_mut().flush();
	settle(&mut app);
	(app, board)
}

/// Shows [`COUNTER`] on `board`, painted and sent whole.
pub fn show_counter(app: &mut App, board: Entity) {
	BeetSceneRoot::load(
		app.world_mut(),
		&MediaBytes::new_bsx(COUNTER),
		Some(board),
	)
	.unwrap();
	settle(app);
}

/// The mean time a frame takes with nothing changing.
pub fn still_frame(app: &mut App) -> Duration {
	const FRAMES: u32 = 50;
	let start = embassy_time::Instant::now();
	for _ in 0..FRAMES {
		app.update();
	}
	Duration::from_micros(start.elapsed().as_micros()) / FRAMES
}

/// Runs the frames an event script's record write takes to paint, then
/// those of whatever fades that started, ie a focused button's.
pub fn settle(app: &mut App) {
	for _ in 0..4 {
		app.update();
	}
	while app
		.world_mut()
		.query::<&VisualTransition>()
		.iter(app.world())
		.any(VisualTransition::is_animating)
	{
		app.update();
	}
}

/// How far `display`'s page is scrolled, which layout leaves out.
pub fn scrolled(app: &App, display: Entity) -> IVec2 {
	app.world().get::<ScrollPosition>(display).unwrap().offset
}

/// The count's text and the rectangle it is drawn in on `display`.
pub fn count(app: &mut App, display: Entity) -> (String, IRect) {
	let offset = scrolled(app, display);
	let (count, text) = app
		.world_mut()
		.query_filtered::<(Entity, &Value), With<FieldRef>>()
		.single(app.world())
		.map(|(entity, value)| (entity, value.to_string()))
		.unwrap();
	let rect = app
		.world_mut()
		.query::<&InlineRects>()
		.iter(app.world())
		.flat_map(|spans| spans.0.iter())
		.find(|(span, _)| *span == count)
		.map(|(_, rect)| *rect)
		.unwrap();
	(
		text,
		IRect::from_corners(rect.min - offset, rect.max - offset),
	)
}

/// The rectangles of the page's buttons on `display`, in reading order: a
/// query's own order changes as one is hovered or pressed.
pub fn buttons(app: &mut App, display: Entity) -> Vec<IRect> {
	let offset = scrolled(app, display);
	let mut buttons = app
		.world_mut()
		.query::<(&Element, &LayoutRect)>()
		.iter(app.world())
		.filter(|(element, _)| element.tag() == "button")
		.map(|(_, rect)| {
			IRect::from_corners(rect.0.min - offset, rect.0.max - offset)
		})
		.collect::<Vec<_>>();
	buttons.sort_by_key(|rect| (rect.min.y, rect.min.x));
	buttons
}

/// Whether each of the buttons and the count is on `display` whole.
pub fn in_view(app: &mut App, display: Entity) -> Vec<bool> {
	let height = app.world().get::<PixelBuffer>(display).unwrap().size().y;
	let count = count(app, display).1;
	buttons(app, display)
		.into_iter()
		.chain([count])
		.map(|rect| rect.min.y >= 0 && rect.max.y <= height as i32)
		.collect()
}

/// Times each stage of a frame, for [`time_press`].
struct StageTimes;

/// When each stage of the current frame ended.
#[derive(Default, Resource)]
struct StageEnds(Vec<(&'static str, embassy_time::Instant)>);

impl StageTimes {
	fn end(name: &'static str) -> impl FnMut(ResMut<StageEnds>) {
		move |mut ends| ends.0.push((name, embassy_time::Instant::now()))
	}
}

impl Plugin for StageTimes {
	fn build(&self, app: &mut App) {
		app.init_resource::<StageEnds>()
			.add_systems(First, Self::end("first"))
			.add_systems(
				PreUpdate,
				(
					Self::end("before scripts")
						.before(async_world_sync_point::<BeetAsyncSyncPoint>),
					Self::end("scripts and records")
						.after(async_world_sync_point::<BeetAsyncSyncPoint>),
					Self::end("claims").after(ResolveClaimsSet),
				),
			)
			.add_systems(Update, Self::end("update"))
			.add_systems(
				PostParseTree,
				(
					Self::end("before cascade").before(ResolveStylesSet),
					Self::end("cascade")
						.after(ResolveStylesSet)
						.before(SurfaceLayoutSet),
					Self::end("layout")
						.after(SurfaceLayoutSet)
						.before(PixelRenderSet),
					Self::end("paint")
						.after(PixelRenderSet)
						.before(flush_pixel_displays),
					Self::end("flush").after(flush_pixel_displays),
				),
			)
			.add_systems(Last, Self::end("last"));
	}
}

/// Runs `press`, then each frame until `display` has been sent the count it
/// changed, logging the milliseconds of every stage, and returns how long that
/// took.
pub fn time_press(
	app: &mut App,
	display: Entity,
	name: &str,
	press: impl FnOnce(&mut App),
) -> Duration {
	let before = count(app, display).0;
	let start = embassy_time::Instant::now();
	let mut rows = Vec::new();
	press(app);
	rows.push(format!("the press itself {}", start.elapsed().as_millis()));
	let mut shown = None;
	// a few frames on, so what follows the count is timed too
	while shown.is_none() || rows.len() < 16 {
		app.world_mut()
			.get_mut::<PixelDisplayFlush>(display)
			.unwrap()
			.0
			.clear();
		app.world_mut().resource_mut::<StageEnds>().0.clear();
		let mut last = embassy_time::Instant::now();
		let frame_start = last;
		app.update();
		let total = frame_start.elapsed().as_millis();
		let mut row = format!("{total} ms:");
		for (stage, end) in &app.world().resource::<StageEnds>().0 {
			row += &format!(" {stage} {},", (*end - last).as_millis());
			last = *end;
		}
		let sent = app
			.world()
			.get::<PixelDisplayFlush>(display)
			.unwrap()
			.0
			.iter()
			.map(|rect| rect.width() * rect.height())
			.sum::<i32>();
		let text = count(app, display).0;
		row += &format!(" {sent} px sent, count {text}");
		rows.push(row);
		if shown.is_none() && text != before && sent > 0 {
			shown = Some(start.elapsed());
		}
		assert!(rows.len() < 200, "the press never reached the display");
	}
	let shown = Duration::from_micros(shown.unwrap().as_micros());
	info!("{name}: shown after {shown:?}");
	rows.iter().for_each(|row| info!("  {row}"));
	shown
}
