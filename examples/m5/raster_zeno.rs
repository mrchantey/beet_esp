//! The rasterizer bench through zeno, its coverage masks blended by our own
//! code straight into RGB565 for the StickS3's panel.
//!
//! Run with: `cargo run --release --no-default-features --features device --example raster_zeno`

#![no_std]
#![no_main]

extern crate alloc;

mod bench;
mod sticks3;

use alloc::vec;
use alloc::vec::Vec;
use beet::prelude::*;
use beet_esp::prelude::*;
use bench::*;
use sticks3::*;
use zeno::Command;
use zeno::Mask;
use zeno::PathBuilder;
use zeno::Scratch;
use zeno::Stroke;

#[beet_esp::main]
fn main() {
	App::new()
		.add_plugins((Esp32Plugin, HealthPlugin, StickS3Plugin))
		.add_systems(PostStartup, run_bench::<Zeno>)
		.run();
}

struct Zeno {
	width: u32,
	height: u32,
	pixels: Vec<u16>,
	scratch: Scratch,
	glyph_size: (u32, u32),
	glyphs: Vec<Vec<u8>>,
}

/// Blends `src` over `dst` by `alpha`, all channels at once at 5 bit alpha.
fn blend565(dst: u16, src: u16, alpha: u8) -> u16 {
	const MASK: u32 = 0x07E0_F81F;
	let alpha = (alpha as u32 + 4) >> 3;
	let dst = (dst as u32 | (dst as u32) << 16) & MASK;
	let src = (src as u32 | (src as u32) << 16) & MASK;
	let out = dst.wrapping_add(src.wrapping_sub(dst).wrapping_mul(alpha) >> 5)
		& MASK;
	(out | out >> 16) as u16
}

impl Zeno {
	/// Blends a coverage mask whose top left is `(left, top)` in `color`,
	/// clipped to the target.
	fn blend(
		&mut self,
		coverage: &[u8],
		(left, top): (i32, i32),
		(width, height): (u32, u32),
		color: u16,
	) {
		for row in 0..height as i32 {
			let y = top + row;
			if y < 0 || y >= self.height as i32 {
				continue;
			}
			for column in 0..width as i32 {
				let x = left + column;
				if x < 0 || x >= self.width as i32 {
					continue;
				}
				let alpha = coverage[(row as u32 * width + column as u32) as usize];
				if alpha == 0 {
					continue;
				}
				let pixel = &mut self.pixels[(y as u32 * self.width + x as u32) as usize];
				*pixel = match alpha {
					255 => color,
					_ => blend565(*pixel, color, alpha),
				};
			}
		}
	}

	fn fill_path(&mut self, path: &[Command], stroke: Option<f32>, color: u16) {
		let mut mask = Mask::with_scratch(path, &mut self.scratch);
		if let Some(width) = stroke {
			mask.style(Stroke::new(width));
		}
		let (coverage, placement) = mask.render();
		self.blend(
			&coverage,
			(placement.left, placement.top),
			(placement.width, placement.height),
			color,
		);
	}
}

impl Raster for Zeno {
	const NAME: &'static str = "zeno";

	fn new(width: u32, height: u32, glyphs: &Glyphs) -> Self {
		Self {
			width,
			height,
			pixels: vec![0; (width * height) as usize],
			scratch: Scratch::new(),
			glyph_size: (glyphs.width, glyphs.height),
			glyphs: glyphs.coverage.clone(),
		}
	}

	fn paint(&mut self, frame: &Frame, steps: &mut Steps) {
		self.pixels.fill(rgb565(BACKGROUND));
		steps.lap();
		let [x, y, width, height, radius] = frame.round_rect;
		let mut path: Vec<Command> = Vec::new();
		path.add_round_rect([x, y], width, height, radius, radius);
		self.fill_path(&path, None, rgb565(FILL));
		steps.lap();

		let [center_x, center_y, radius, width] = frame.circle;
		path.clear();
		path.add_circle([center_x, center_y], radius);
		self.fill_path(&path, Some(width), rgb565(STROKE));
		steps.lap();

		let glyphs = core::mem::take(&mut self.glyphs);
		for (index, x, y) in frame.glyphs.iter() {
			self.blend(&glyphs[*index], (*x, *y), self.glyph_size, rgb565(INK));
		}
		self.glyphs = glyphs;
		steps.lap();
	}

	fn to_rgb565(&self, out: &mut [u16]) { out.copy_from_slice(&self.pixels); }
}
