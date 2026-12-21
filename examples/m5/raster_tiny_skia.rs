//! The rasterizer bench through tiny-skia (`no-std-float`), painting into its
//! premultiplied RGBA pixmap, converted to RGB565 for the StickS3's panel.
//!
//! Run with: `cargo run --release --no-default-features --features device --example raster_tiny_skia`

#![no_std]
#![no_main]

extern crate alloc;

mod bench;
mod sticks3;

use alloc::vec::Vec;
use beet::prelude::*;
use beet_esp::prelude::*;
use bench::*;
use sticks3::*;
use tiny_skia::Color;
use tiny_skia::FillRule;
use tiny_skia::Paint;
use tiny_skia::Path;
use tiny_skia::PathBuilder;
use tiny_skia::Pixmap;
use tiny_skia::PixmapPaint;
use tiny_skia::PremultipliedColorU8;
use tiny_skia::Stroke;
use tiny_skia::Transform;

#[beet_esp::main]
fn main() {
	App::new()
		.add_plugins((Esp32Plugin, HealthPlugin, StickS3Plugin))
		.add_systems(PostStartup, run_bench::<TinySkia>)
		.run();
}

struct TinySkia {
	pixmap: Pixmap,
	/// Each glyph premultiplied in the ink color.
	glyphs: Vec<Pixmap>,
}

fn color([red, green, blue]: [u8; 3]) -> Color {
	Color::from_rgba8(red, green, blue, 255)
}

fn paint(rgb: [u8; 3]) -> Paint<'static> {
	let mut paint = Paint::default();
	paint.set_color(color(rgb));
	paint.anti_alias = true;
	paint
}

/// A rounded rectangle from four quarter circles, as cubics.
fn round_rect([x, y, width, height, radius]: [f32; 5]) -> Option<Path> {
	// the cubic control distance approximating a quarter circle
	let handle = radius * 0.552_284_8;
	let (right, bottom) = (x + width, y + height);
	let mut path = PathBuilder::new();
	path.move_to(x + radius, y);
	path.line_to(right - radius, y);
	path.cubic_to(right - radius + handle, y, right, y + radius - handle, right, y + radius);
	path.line_to(right, bottom - radius);
	path.cubic_to(right, bottom - radius + handle, right - radius + handle, bottom, right - radius, bottom);
	path.line_to(x + radius, bottom);
	path.cubic_to(x + radius - handle, bottom, x, bottom - radius + handle, x, bottom - radius);
	path.line_to(x, y + radius);
	path.cubic_to(x, y + radius - handle, x + radius - handle, y, x + radius, y);
	path.close();
	path.finish()
}

impl Raster for TinySkia {
	const NAME: &'static str = "tiny-skia";

	fn new(width: u32, height: u32, glyphs: &Glyphs) -> Self {
		let ink = color(INK).premultiply().to_color_u8();
		let glyphs = glyphs
			.coverage
			.iter()
			.map(|coverage| {
				let mut glyph = Pixmap::new(glyphs.width, glyphs.height).unwrap();
				for (pixel, alpha) in glyph.pixels_mut().iter_mut().zip(coverage) {
					let scale = |channel: u8| (channel as u16 * *alpha as u16 / 255) as u8;
					*pixel = PremultipliedColorU8::from_rgba(
						scale(ink.red()),
						scale(ink.green()),
						scale(ink.blue()),
						*alpha,
					)
					.unwrap();
				}
				glyph
			})
			.collect();
		Self {
			pixmap: Pixmap::new(width, height).unwrap(),
			glyphs,
		}
	}

	fn paint(&mut self, frame: &Frame, steps: &mut Steps) {
		self.pixmap.fill(color(BACKGROUND));
		steps.lap();
		if let Some(path) = round_rect(frame.round_rect) {
			self.pixmap.fill_path(
				&path,
				&paint(FILL),
				FillRule::Winding,
				Transform::identity(),
				None,
			);
		}
		steps.lap();
		let [center_x, center_y, radius, width] = frame.circle;
		if let Some(path) = PathBuilder::from_circle(center_x, center_y, radius) {
			let stroke = Stroke {
				width,
				..Default::default()
			};
			self.pixmap.stroke_path(
				&path,
				&paint(STROKE),
				&stroke,
				Transform::identity(),
				None,
			);
		}
		steps.lap();
		for (index, x, y) in frame.glyphs.iter() {
			self.pixmap.draw_pixmap(
				*x,
				*y,
				self.glyphs[*index].as_ref(),
				&PixmapPaint::default(),
				Transform::identity(),
				None,
			);
		}
		steps.lap();
	}

	fn to_rgb565(&self, out: &mut [u16]) {
		// every pixel is opaque over the background, so premultiplied is plain
		for (pixel, out) in self.pixmap.pixels().iter().zip(out.iter_mut()) {
			*out = rgb565([pixel.red(), pixel.green(), pixel.blue()]);
		}
	}
}
