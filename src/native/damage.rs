//! Track the ordered drawing commands affecting each 32 x 32 pixel tile.
//! No copy of the screen or of the previous frame's meshes is retained.
use egui::{
    ClippedPrimitive, Rect,
    epaint::{Primitive, WHITE_UV, util::hash},
};
use std::ops::Range;

pub(super) const TILE: usize = 32;

#[derive(Clone, Copy, Default)]
struct Tile {
    front: u64,
    next: u64,
    invalid: bool,
    changed_last_frame: bool,
}

impl Tile {
    fn changed(&self) -> bool {
        self.invalid || self.next != self.front
    }
}

#[derive(Default)]
pub(super) struct Damage {
    size: [usize; 2],
    tiles: Vec<Tile>,
    // One contiguous range of rectangles per horizontal tile band.
    bands: Vec<Range<usize>>,
    pub rects: Vec<softbuffer::Rect>,
}

impl Damage {
    pub fn begin(&mut self, size: [usize; 2]) {
        let resized = self.size != size;
        if resized {
            self.size = size;
            let rows = size[1].div_ceil(TILE);
            self.tiles
                .resize(size[0].div_ceil(TILE) * rows, Tile::default());
            self.bands.resize(rows, 0..0);
        }
        self.rects.clear();
        for tile in &mut self.tiles {
            tile.next = 0;
            tile.invalid = resized;
        }
    }

    pub fn record(&mut self, job: &ClippedPrimitive, patch: Option<Rect>) {
        let Primitive::Mesh(mesh) = &job.primitive else {
            return;
        };
        let clip = job.clip_rect;
        let cols = self.size[0].div_ceil(TILE);
        let xy = |p: egui::Pos2| u64::from(p.x.to_bits()) | (u64::from(p.y.to_bits()) << 32);
        let key = hash((mesh.texture_id, xy(clip.min), xy(clip.max)));
        for indices in mesh.indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| mesh.vertices[indices[i] as usize]);
            let min = a.pos.min(b.pos).min(c.pos).max(clip.min);
            let max = a.pos.max(b.pos).max(c.pos).min(clip.max);
            if max.x <= min.x || max.y <= min.y {
                continue;
            }
            let tex_changed = patch.is_some_and(|patch| {
                (a.uv != WHITE_UV || b.uv != WHITE_UV || c.uv != WHITE_UV)
                    && patch.intersects(Rect::from_min_max(
                        a.uv.min(b.uv).min(c.uv),
                        a.uv.max(b.uv).max(c.uv),
                    ))
            });
            // Hash one contiguous slice instead of feeding each channel separately.
            let rgba = |color: egui::Color32| u64::from(u32::from_ne_bytes(color.to_array()));
            let fingerprint = hash([
                key,
                xy(a.pos),
                xy(b.pos),
                xy(c.pos),
                xy(a.uv),
                xy(b.uv),
                xy(c.uv),
                rgba(a.color) | (rgba(b.color) << 32),
                rgba(c.color),
            ]);
            let left = min.x as usize / TILE;
            let right = (max.x.ceil() as usize).div_ceil(TILE);
            for row in min.y as usize / TILE..(max.y.ceil() as usize).div_ceil(TILE) {
                let offset = row * cols;
                for tile in &mut self.tiles[offset + left..offset + right] {
                    // Order matters for transparent layers and overlapping widgets.
                    tile.next = tile
                        .next
                        .wrapping_mul(0x9e3779b185ebca87)
                        .wrapping_add(fingerprint);
                    tile.invalid |= tex_changed;
                }
            }
        }
    }

    pub fn changed(&self) -> bool {
        self.tiles.iter().any(Tile::changed)
    }

    // Only advance history when actually submitting a frame. An age-two
    // Wayland buffer also needs the changes from the last submitted frame.
    pub fn prepare(&mut self, age: u8) {
        let [width, height] = self.size;
        let cols = width.div_ceil(TILE);
        for (row, tiles) in self.tiles.chunks_mut(cols).enumerate() {
            let start = self.rects.len();
            let y = row * TILE;
            let mut run = None;
            for (col, tile) in tiles.iter_mut().enumerate() {
                let changed = tile.changed();
                let redraw = changed
                    || match age {
                        1 => false,
                        2 => tile.changed_last_frame,
                        _ => true,
                    };
                tile.front = tile.next;
                tile.changed_last_frame = changed;
                if redraw {
                    run.get_or_insert(col);
                }
                if (!redraw || col + 1 == cols)
                    && let Some(first) = run.take()
                {
                    let x = first * TILE;
                    let end = ((col + usize::from(redraw)) * TILE).min(width);
                    self.rects.push(softbuffer::Rect {
                        x: x as u32,
                        y: y as u32,
                        width: ((end - x) as u32).try_into().unwrap(),
                        height: ((height - y).min(TILE) as u32).try_into().unwrap(),
                    });
                }
            }
            self.bands[row] = start..self.rects.len();
        }
    }

    pub fn band(&self, index: usize) -> &[softbuffer::Rect] {
        &self.rects[self.bands[index].clone()]
    }
}
