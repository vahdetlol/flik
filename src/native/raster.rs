//! Paint egui triangles directly into the compositor's XRGB buffer.
//! Retain textures and tile fingerprints, never a second image of the window.
use super::damage::{Damage, TILE};
use egui::{
    ClippedPrimitive, Color32, ColorImage, ImageData, Pos2, Rect, TextureId, TexturesDelta,
    epaint::{Primitive, Vertex, WHITE_UV},
};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct Painter {
    textures: HashMap<TextureId, Arc<ColorImage>>,
    damage: Damage,
}

impl Painter {
    // Texture contents belong to egui and outlive individual window surfaces.
    pub fn forget_surface(&mut self) {
        self.damage = Damage::default();
    }

    pub fn prepare(
        &mut self,
        [width, height]: [usize; 2],
        scale: f32,
        meshes: &mut [ClippedPrimitive],
        delta: &mut TexturesDelta,
    ) -> bool {
        let mut patches = HashMap::new();
        for (id, updates) in delta.set.drain() {
            let mut changed = Rect::NOTHING;
            for patch in updates {
                let ImageData::Color(image) = patch.image;
                if let Some([x, y]) = patch.pos {
                    let atlas = Arc::make_mut(self.textures.get_mut(&id).expect("missing texture"));
                    for (row, data) in image.pixels.chunks_exact(image.width()).enumerate() {
                        let start = (y + row) * atlas.width() + x;
                        atlas.pixels[start..start + data.len()].copy_from_slice(data);
                    }
                    // Include the half-texel footprint of the bilinear sampler.
                    let uv = |u: f32, v: f32| {
                        egui::pos2(u / atlas.width() as f32, v / atlas.height() as f32)
                    };
                    changed = changed.union(Rect::from_min_max(
                        uv(x as f32 - 0.5, y as f32 - 0.5),
                        uv(
                            (x + image.width()) as f32 + 0.5,
                            (y + image.height()) as f32 + 0.5,
                        ),
                    ));
                } else {
                    self.textures.insert(id, image);
                    changed = Rect::EVERYTHING;
                }
            }
            patches.insert(id, changed);
        }

        self.damage.begin([width, height]);
        let screen = Rect::from_min_max(Pos2::ZERO, egui::pos2(width as f32, height as f32));
        for job in meshes {
            let Primitive::Mesh(mesh) = &mut job.primitive else {
                continue;
            };
            let physical = |p: Pos2| egui::pos2((p.x * scale).round(), (p.y * scale).round());
            let clip = job.clip_rect;
            job.clip_rect =
                Rect::from_min_max(physical(clip.min), physical(clip.max)).intersect(screen);
            if scale != 1.0 {
                for v in &mut mesh.vertices {
                    v.pos *= scale;
                }
            }
            let patch = patches.get(&mesh.texture_id).copied();
            self.damage.record(job, patch);
        }

        self.damage.changed()
    }

    pub fn paint(
        &mut self,
        pixels: &mut [u32],
        width: usize,
        meshes: Vec<ClippedPrimitive>,
        age: u8,
    ) -> &[softbuffer::Rect] {
        self.damage.prepare(age);
        for rect in &self.damage.rects {
            let x = rect.x as usize;
            let end = x + rect.width.get() as usize;
            for y in rect.y..rect.y + rect.height.get() {
                let start = y as usize * width;
                pixels[start + x..start + end].fill(0);
            }
        }
        for job in meshes {
            let Primitive::Mesh(mesh) = job.primitive else {
                continue;
            };
            let texture = &self.textures[&mesh.texture_id];
            let mut target = Target {
                pixels,
                width,
                clip: job.clip_rect,
                damage: &self.damage,
            };
            let mut indices = mesh.indices.as_slice();
            while let [a, b, c, rest @ ..] = indices {
                let vertices = [*a, *b, *c].map(|i| mesh.vertices[i as usize]);
                // egui emits two triangles per glyph with a shared diagonal.
                if let [x, y, d, tail @ ..] = rest
                    && x == c
                    && y == b
                    && target.glyph(vertices, mesh.vertices[*d as usize], texture)
                {
                    indices = tail;
                } else {
                    target.triangle(vertices, texture);
                    indices = rest;
                }
            }
        }
        &self.damage.rects
    }

    pub fn free(&mut self, mut delta: TexturesDelta) {
        for id in delta.free.drain() {
            self.textures.remove(&id);
        }
    }
}

struct Target<'a> {
    pixels: &'a mut [u32],
    width: usize,
    clip: Rect,
    damage: &'a Damage,
}

// Pixel centers lie at n + 0.5. Half-open spans cover shared edges once,
// including translucent triangles in charts, gradients and anti-aliased text.
fn first_pixel(coord: f32) -> usize {
    (coord - 0.5).ceil() as usize
}

fn edge(a: Vertex, b: Vertex, y: f32) -> Vertex {
    let t = ((y - a.pos.y) / (b.pos.y - a.pos.y)).clamp(0.0, 1.0);
    Vertex {
        pos: a.pos.lerp(b.pos, t),
        uv: a.uv.lerp(b.uv, t),
        color: a.color.lerp_to_gamma(b.color, t),
    }
}

impl Target<'_> {
    // For unscaled, pixel-aligned text, a row of the font atlas maps
    // directly to a row on screen. Other quads keep bilinear filtering.
    fn glyph(&mut self, [a, b, c]: [Vertex; 3], d: Vertex, texture: &ColorImage) -> bool {
        if a.uv == d.uv
            || b.pos != egui::pos2(d.pos.x, a.pos.y)
            || c.pos != egui::pos2(a.pos.x, d.pos.y)
            || b.uv != egui::pos2(d.uv.x, a.uv.y)
            || c.uv != egui::pos2(a.uv.x, d.uv.y)
            || a.color != b.color
            || a.color != c.color
            || a.color != d.color
        {
            return false;
        }
        let size = egui::vec2(texture.width() as f32, texture.height() as f32);
        let uv = a.uv.to_vec2() * size;
        let uv_end = d.uv.to_vec2() * size;
        let origin = a.pos.round();
        let end = d.pos.round();
        let texel = uv.round();
        let extent = end - origin;
        if extent.x <= 0.0
            || extent.y <= 0.0
            || (origin - a.pos).abs().max_elem() > 0.001
            || (end - d.pos).abs().max_elem() > 0.001
            || (texel - uv).abs().max_elem() > 0.001
            || (texel + extent - uv_end).abs().max_elem() > 0.001
            || texel.min_elem() < 0.0
            || (texel + extent - size).max_elem() > 0.0
        {
            return false;
        }
        let min = origin.max(self.clip.min);
        let max = end.min(self.clip.max);
        if min.x >= max.x || min.y >= max.y {
            return true;
        }
        let start = min.y as usize;
        let stop = max.y as usize;
        for band in start / TILE..stop.div_ceil(TILE) {
            for rect in self.damage.band(band) {
                let x0 = (min.x as usize).max(rect.x as usize);
                let x1 = (max.x as usize).min((rect.x + rect.width.get()) as usize);
                if x0 >= x1 {
                    continue;
                }
                let u = (texel.x + (x0 as f32 - origin.x)) as usize;
                for y in start.max(band * TILE)..stop.min((band + 1) * TILE) {
                    let v = (texel.y + (y as f32 - origin.y)) as usize;
                    let src = v * texture.width() + u;
                    let dst = y * self.width + x0;
                    let row = &texture.pixels[src..src + (x1 - x0)];
                    for (pixel, &mask) in self.pixels[dst..dst + (x1 - x0)].iter_mut().zip(row) {
                        if mask != Color32::TRANSPARENT {
                            blend(
                                pixel,
                                if mask == Color32::WHITE {
                                    a.color
                                } else {
                                    a.color * mask
                                },
                            );
                        }
                    }
                }
            }
        }
        true
    }

    fn triangle(&mut self, mut vertices: [Vertex; 3], texture: &ColorImage) {
        let [a, b, c] = vertices;
        let min = a.pos.min(b.pos).min(c.pos).max(self.clip.min);
        let max = a.pos.max(b.pos).max(c.pos).min(self.clip.max);
        let start = first_pixel(min.y);
        let end = first_pixel(max.y);
        let left_bound = first_pixel(min.x);
        let right_bound = first_pixel(max.x);
        if start >= end || left_bound >= right_bound {
            return;
        }
        vertices.sort_unstable_by(|a, b| a.pos.y.total_cmp(&b.pos.y));
        let [a, b, c] = vertices;
        let textured = vertices.iter().any(|v| v.uv != WHITE_UV);
        for band in start / TILE..end.div_ceil(TILE) {
            let spans = self.damage.band(band);
            for rect in spans {
                let x_min = left_bound.max(rect.x as usize);
                let x_max = right_bound.min((rect.x + rect.width.get()) as usize);
                if x_min >= x_max {
                    continue;
                }
                for y in start.max(band * TILE)..end.min((band + 1) * TILE) {
                    let center = y as f32 + 0.5;
                    let mut left = edge(a, c, center);
                    let mut right = if center < b.pos.y {
                        edge(a, b, center)
                    } else {
                        edge(b, c, center)
                    };
                    if left.pos.x > right.pos.x {
                        std::mem::swap(&mut left, &mut right);
                    }
                    let x0 = first_pixel(left.pos.x).max(x_min);
                    let x1 = first_pixel(right.pos.x).min(x_max);
                    if x0 >= x1 {
                        continue;
                    }
                    let row = y * self.width;
                    let span = &mut self.pixels[row + x0..row + x1];
                    if !textured && left.color == right.color {
                        if left.color.a() == 255 {
                            span.fill(rgb(left.color));
                        } else if left.color != Color32::TRANSPARENT {
                            for pixel in span {
                                blend(pixel, left.color);
                            }
                        }
                        continue;
                    }
                    let step = (right.pos.x - left.pos.x).recip();
                    for (i, pixel) in span.iter_mut().enumerate() {
                        let t = (((x0 + i) as f32 + 0.5 - left.pos.x) * step).clamp(0.0, 1.0);
                        let mut color = left.color.lerp_to_gamma(right.color, t);
                        if textured {
                            color = color * sample(texture, left.uv.lerp(right.uv, t));
                        }
                        blend(pixel, color);
                    }
                }
            }
        }
    }
}

#[inline]
fn blend(pixel: &mut u32, color: Color32) {
    if color.a() == 255 {
        *pixel = rgb(color);
    } else if color != Color32::TRANSPARENT {
        let [b, g, r, _] = pixel.to_le_bytes();
        *pixel = rgb(Color32::from_rgb(r, g, b).blend(color));
    }
}

fn rgb(c: Color32) -> u32 {
    u32::from_le_bytes([c.b(), c.g(), c.r(), 0])
}

// Bilinear filtering at texel centers keeps text sharp at fractional scales.
fn sample(texture: &ColorImage, uv: Pos2) -> Color32 {
    let [w, h] = texture.size;
    let x = (uv.x * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let y = (uv.y * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let x0 = x as usize;
    let y0 = y as usize;
    // Pixel-aligned glyphs need just one texel.
    if x == x0 as f32 && y == y0 as f32 {
        return texture.pixels[y0 * w + x0];
    }
    let row = |j: usize| {
        let pixels = &texture.pixels[j * w..];
        pixels[x0].lerp_to_gamma(pixels[(x0 + 1).min(w - 1)], x.fract())
    };
    row(y0).lerp_to_gamma(row((y0 + 1).min(h - 1)), y.fract())
}
