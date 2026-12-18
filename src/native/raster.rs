//! Paint egui triangles directly into the compositor's XRGB buffer.
use egui::{
    ClippedPrimitive, Color32, ColorImage, ImageData, Pos2, Rect, TextureId, TexturesDelta,
    epaint::{Primitive, Vertex, WHITE_UV},
};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct Painter {
    textures: HashMap<TextureId, Arc<ColorImage>>,
}

impl Painter {
    pub fn prepare(
        &mut self,
        [width, height]: [usize; 2],
        scale: f32,
        meshes: &mut [ClippedPrimitive],
        delta: &mut TexturesDelta,
    ) {
        for (id, updates) in delta.set.drain() {
            for patch in updates {
                let ImageData::Color(image) = patch.image;
                if let Some([x, y]) = patch.pos {
                    let atlas = Arc::make_mut(self.textures.get_mut(&id).expect("missing texture"));
                    for (row, data) in image.pixels.chunks_exact(image.width()).enumerate() {
                        let start = (y + row) * atlas.width() + x;
                        atlas.pixels[start..start + data.len()].copy_from_slice(data);
                    }
                } else {
                    self.textures.insert(id, image);
                }
            }
        }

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
        }
    }

    pub fn paint(&mut self, pixels: &mut [u32], width: usize, meshes: Vec<ClippedPrimitive>) {
        pixels.fill(0);
        for job in meshes {
            let Primitive::Mesh(mesh) = job.primitive else {
                continue;
            };
            let texture = &self.textures[&mesh.texture_id];
            let mut target = Target {
                pixels,
                width,
                clip: job.clip_rect,
            };
            for indices in mesh.indices.chunks_exact(3) {
                let vertices = [0, 1, 2].map(|i| mesh.vertices[indices[i] as usize]);
                target.triangle(vertices, texture);
            }
        }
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
        for y in start..end {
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
            let x0 = first_pixel(left.pos.x).max(left_bound);
            let x1 = first_pixel(right.pos.x).min(right_bound);
            if x0 >= x1 {
                continue;
            }
            let row = y * self.width;
            let span = &mut self.pixels[row + x0..row + x1];
            if !textured && left.color == right.color && left.color.a() == 255 {
                span.fill(rgb(left.color));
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
