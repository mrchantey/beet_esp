//! The rasterizer bench's frame and timing, shared by each rasterizer's
//! example: a rounded rectangle, a stroked circle and twenty glyphs from a
//! bitmap font, painted at the StickS3's 135 by 240 and the CoreS3's 320 by
//! 240, the smaller frame then sent to the panel.

use crate::sticks3::StickHardware;
use alloc::vec;
use alloc::vec::Vec;
use beet::prelude::*;
use beet_esp::esp_hal::time::Instant;
use embedded_graphics::image::GetPixel;
use embedded_graphics::mono_font::MonoFont;
use embedded_graphics::mono_font::ascii::FONT_10X20;
use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::pixelcolor::raw::RawU16;
use embedded_graphics::prelude::*;

/// The twenty glyphs, as two lines of ten.
pub const TEXT: [&str; 2] = ["count 1234", "beet ok 56"];
/// Frames timed per measurement.
pub const FRAMES: u32 = 20;
/// The background, opaque.
pub const BACKGROUND: [u8; 3] = [0x10, 0x18, 0x20];
/// The rounded rectangle's fill.
pub const FILL: [u8; 3] = [0x2e, 0x7d, 0x32];
/// The circle's stroke.
pub const STROKE: [u8; 3] = [0xff, 0xc1, 0x07];
/// The glyphs' color.
pub const INK: [u8; 3] = [0xff, 0xff, 0xff];

/// A rasterizer under test, painting [`Frame`] into pixels of its own.
pub trait Raster: Sized {
	/// The name its results are logged under.
	const NAME: &'static str;
	/// Prepares a `width` by `height` target and the glyphs' coverage.
	fn new(width: u32, height: u32, glyphs: &Glyphs) -> Self;
	/// Paints the frame into the rasterizer's own pixels, lapping `steps`
	/// after the background, the rectangle, the circle and the glyphs.
	fn paint(&mut self, frame: &Frame, steps: &mut Steps);
	/// Converts its pixels into the panel's RGB565, row major.
	fn to_rgb565(&self, out: &mut [u16]);
}

/// The time each paint step took, summed over frames.
pub struct Steps {
	last: Instant,
	next: usize,
	/// Microseconds per step: background, rectangle, circle, glyphs.
	pub micros: [u64; 4],
}

impl Steps {
	/// Starts timing a frame's first step.
	pub fn new() -> Self {
		Self {
			last: Instant::now(),
			next: 0,
			micros: [0; 4],
		}
	}

	/// Ends the current step, starting the next.
	pub fn lap(&mut self) {
		let now = Instant::now();
		self.micros[self.next % 4] += (now - self.last).as_micros();
		self.last = now;
		self.next += 1;
	}

	/// Restarts the clock at a frame's first step, keeping the sums.
	pub fn restart(&mut self) {
		self.last = Instant::now();
		self.next = 0;
	}
}

/// What one frame holds, laid out for its size.
pub struct Frame {
	/// The rounded rectangle: x, y, width, height, corner radius.
	pub round_rect: [f32; 5],
	/// The circle: center x, center y, radius, stroke width.
	pub circle: [f32; 4],
	/// Each glyph's index into [`Glyphs`] and its top left corner.
	pub glyphs: Vec<(usize, i32, i32)>,
}

impl Frame {
	/// The frame laid out for a `width` wide target.
	pub fn new(width: u32, glyphs: &Glyphs) -> Self {
		let width = width as f32;
		let placed = TEXT
			.iter()
			.enumerate()
			.flat_map(|(line, text)| {
				text.chars().enumerate().map(move |(column, ch)| {
					(
						glyphs.index(ch),
						12 + column as i32 * glyphs.width as i32,
						90 + line as i32 * (glyphs.height as i32 + 2),
					)
				})
			})
			.collect();
		Self {
			round_rect: [8., 8., width - 16., 64., 12.],
			circle: [width / 2., 180., 40., 4.],
			glyphs: placed,
		}
	}
}

/// A bitmap font's glyphs as 8-bit coverage, the font's whole ascii range.
pub struct Glyphs {
	/// A glyph's width in pixels.
	pub width: u32,
	/// A glyph's height in pixels.
	pub height: u32,
	font: &'static MonoFont<'static>,
	/// Coverage per glyph, row major, `0` or `255`.
	pub coverage: Vec<Vec<u8>>,
}

impl Glyphs {
	/// Every glyph of `FONT_10X20`.
	pub fn new() -> Self {
		let font = &FONT_10X20;
		let size = font.character_size;
		let columns = font.image.size().width / size.width;
		let count =
			columns * (font.image.size().height / size.height);
		let coverage = (0..count)
			.map(|index| {
				let origin = Point::new(
					((index % columns) * size.width) as i32,
					((index / columns) * size.height) as i32,
				);
				(0..size.height as i32)
					.flat_map(|y| {
						(0..size.width as i32).map(move |x| {
							match font.image.pixel(origin + Point::new(x, y))
							{
								Some(BinaryColor::On) => 255,
								_ => 0,
							}
						})
					})
					.collect()
			})
			.collect();
		Self {
			width: size.width,
			height: size.height,
			font,
			coverage,
		}
	}

	/// The glyph index of `ch`.
	pub fn index(&self, ch: char) -> usize {
		self.font.glyph_mapping.index(ch)
	}
}

/// Packs an 8-bit RGB triple into RGB565.
pub fn rgb565([red, green, blue]: [u8; 3]) -> u16 {
	(red as u16 >> 3) << 11 | (green as u16 >> 2) << 5 | blue as u16 >> 3
}

/// Times `R` at both sizes, then shows the StickS3 sized frame on the panel.
pub fn run_bench<R: Raster>(mut hardware: NonSendMut<StickHardware>) -> Result {
	let glyphs = Glyphs::new();
	for (width, height) in [(320, 240), (135, 240)] {
		let frame = Frame::new(width, &glyphs);
		let mut raster = R::new(width, height, &glyphs);
		let mut pixels = vec![0u16; (width * height) as usize];
		// the first frame warms the caches and any lazy allocation
		raster.paint(&frame, &mut Steps::new());

		let mut steps = Steps::new();
		let start = Instant::now();
		for _ in 0..FRAMES {
			steps.restart();
			raster.paint(&frame, &mut steps);
		}
		let paint = start.elapsed().as_micros() / FRAMES as u64;
		let [background, rectangle, circle, glyphs] =
			steps.micros.map(|micros| micros / FRAMES as u64);
		info!(
			"bench {} {width}x{height} steps: background {background} us, rounded rectangle {rectangle} us, stroked circle {circle} us, 20 glyphs {glyphs} us",
			R::NAME,
		);

		let start = Instant::now();
		for _ in 0..FRAMES {
			raster.to_rgb565(&mut pixels);
		}
		let convert = start.elapsed().as_micros() / FRAMES as u64;

		info!(
			"bench {} {width}x{height}: paint {paint} us, to rgb565 {convert} us, frame {} us",
			R::NAME,
			paint + convert,
		);

		if width == crate::sticks3::WIDTH as u32 {
			let start = Instant::now();
			hardware
				.panel
				.set_pixels(
					0,
					0,
					width as u16 - 1,
					height as u16 - 1,
					pixels.iter().map(|pixel| Rgb565::from(RawU16::new(*pixel))),
				)
				.map_err(|err| bevyhow!("{err:?}"))?;
			let blit = start.elapsed().as_micros();
			info!(
				"bench {} panel: full frame of {} bytes sent in {blit} us",
				R::NAME,
				width * height * 2,
			);
		}
	}
	Ok(())
}
