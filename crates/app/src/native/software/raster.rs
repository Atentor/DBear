//! Draw egui meshes directly into a top-down Windows RGB bitmap.
use egui::{
    ClippedPrimitive, Color32, ColorImage, ImageData, Mesh, Pos2, Rect, TextureFilter, TextureId,
    TextureOptions, TextureWrapMode, TexturesDelta, Vec2,
    epaint::{Primitive, Vertex, WHITE_UV},
    pos2, vec2,
};
use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, LazyLock},
};

// Virtual textures sample the normal glyph atlas using an editor-only coverage curve.
const EDITOR_LIGHT: TextureId = TextureId::User(0x4442_4541_5200_0001);
const EDITOR_SEMIBOLD: TextureId = TextureId::User(0x4442_4541_5200_0002);
const EDITOR_BOLD: TextureId = TextureId::User(0x4442_4541_5200_0003);

fn color_glyph_tint(color: Color32) -> bool {
    // epaint retains an intrinsic-color glyph by tinting it only for opacity.
    color == Color32::from_white_alpha(color.a())
}

pub(super) fn editor_texture(weight: theme::FontWeight) -> Option<TextureId> {
    use theme::FontWeight;
    match weight {
        FontWeight::Default | FontWeight::Regular => None,
        FontWeight::Light => Some(EDITOR_LIGHT),
        FontWeight::Semibold => Some(EDITOR_SEMIBOLD),
        FontWeight::Bold => Some(EDITOR_BOLD),
    }
}

fn editor_coverage(id: TextureId) -> Option<&'static [u8; 256]> {
    fn curve(gamma: f32) -> [u8; 256] {
        std::array::from_fn(|alpha| ((alpha as f32 / 255.).powf(gamma) * 255.).round() as u8)
    }

    static LIGHT: LazyLock<[u8; 256]> = LazyLock::new(|| curve(1.65));
    static SEMIBOLD: LazyLock<[u8; 256]> = LazyLock::new(|| curve(0.7));
    static BOLD: LazyLock<[u8; 256]> = LazyLock::new(|| curve(0.45));
    match id {
        EDITOR_LIGHT => Some(&LIGHT),
        EDITOR_SEMIBOLD => Some(&SEMIBOLD),
        EDITOR_BOLD => Some(&BOLD),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Raster {
    pixels: Vec<u32>,
    textures: HashMap<TextureId, Texture>,
    previous: Option<Frame>,
}

struct Frame {
    size: [usize; 2],
    scale: f32,
    clear: Color32,
    primitives: Vec<ClippedPrimitive>,
}

impl Frame {
    /// Compare geometry directly: no hash collisions, and no second framebuffer.
    /// Cover both the old and new footprints so removed or moved items are erased.
    fn damage(&self, next: &[ClippedPrimitive]) -> Rect {
        let mut dirty = Rect::NOTHING;
        for (old, new) in self.primitives.iter().zip(next) {
            if old.clip_rect == new.clip_rect {
                match (&old.primitive, &new.primitive) {
                    (Primitive::Mesh(a), Primitive::Mesh(b)) if a.texture_id == b.texture_id => {
                        if a == b {
                            continue;
                        }
                        dirty = dirty.union(mesh_damage(a, b).intersect(new.clip_rect));
                        continue;
                    }
                    (Primitive::Clear(a), Primitive::Clear(b)) if a == b => continue,
                    _ => {}
                }
            }
            dirty = dirty.union(bounds(old)).union(bounds(new));
        }
        let paired = self.primitives.len().min(next.len());
        for item in self.primitives[paired..].iter().chain(&next[paired..]) {
            dirty = dirty.union(bounds(item));
        }
        dirty
    }
}

fn bounds(item: &ClippedPrimitive) -> Rect {
    item.clip_rect.intersect(match &item.primitive {
        Primitive::Mesh(mesh) => mesh.calc_bounds(),
        Primitive::Clear(rect) => *rect,
        Primitive::Callback(_) => Rect::NOTHING,
    })
}

fn mesh_damage(old: &Mesh, new: &Mesh) -> Rect {
    // egui batches a hover background and thousands of unchanged glyphs into
    // one mesh. Inserting the background shifts every subsequent vertex index.
    // Compare the common tail relative to the *end* of each vertex array.
    let prefix = old
        .indices
        .iter()
        .zip(&new.indices)
        .take_while(|&(&a, &b)| a == b && old.vertices[a as usize] == new.vertices[b as usize])
        .count();
    let mut start = prefix / 3 * 3;
    let tail = old.indices[start..]
        .iter()
        .rev()
        .zip(new.indices[start..].iter().rev())
        .take_while(|&(&a, &b)| {
            old.vertices.len() - a as usize == new.vertices.len() - b as usize
                && old.vertices[a as usize] == new.vertices[b as usize]
        })
        .count();
    let mut end = tail / 3 * 3;

    // Keep both triangles of a possible fast-path quad in the same region.
    let joined = |indices: &[u32], at: usize| {
        at >= 3
            && at + 3 <= indices.len()
            && indices[at - 1] == indices[at]
            && indices[at - 2] == indices[at + 1]
    };
    while joined(&old.indices, start) || joined(&new.indices, start) {
        start -= 3;
    }
    while joined(&old.indices, old.indices.len() - end)
        || joined(&new.indices, new.indices.len() - end)
    {
        end -= 3;
    }

    let mut dirty = Rect::NOTHING;
    for mesh in [old, new] {
        for &n in &mesh.indices[start..mesh.indices.len() - end] {
            dirty.extend_with(mesh.vertices[n as usize].pos);
        }
    }
    dirty
}

impl Raster {
    #[cfg(test)]
    pub(super) fn render(
        &mut self,
        size: [usize; 2],
        pixels_per_point: f32,
        clear: Color32,
        primitives: &[ClippedPrimitive],
        textures: &TexturesDelta,
    ) -> &[u32] {
        self.render_damage(size, pixels_per_point, clear, primitives.to_vec(), textures)
            .0
    }

    /// Always return a complete bitmap for WM_PAINT, plus the rows touched by this frame.
    pub(super) fn render_damage(
        &mut self,
        size: [usize; 2],
        pixels_per_point: f32,
        clear: Color32,
        primitives: Vec<ClippedPrimitive>,
        textures: &TexturesDelta,
    ) -> (&[u32], Range<usize>) {
        for (&id, changes) in &textures.set {
            for change in changes {
                let ImageData::Color(image) = &change.image;
                if let Some([x, y]) = change.pos {
                    if let Some(texture) = self.textures.get_mut(&id) {
                        texture.patch(x, y, image);
                        texture.options = change.options;
                    }
                } else {
                    self.textures.insert(
                        id,
                        Texture {
                            image: Arc::clone(image),
                            options: change.options,
                        },
                    );
                }
            }
        }

        let [width, height] = size;
        // Release the previous mesh buffers after comparison, before painting.
        let dirty = if let Some(frame) = self.previous.take()
            && frame.size == size
            && frame.scale == pixels_per_point
            && frame.clear == clear
            && textures.set.is_empty()
        {
            frame.damage(&primitives)
        } else {
            self.pixels.resize(width * height, rgb(clear));
            Rect::EVERYTHING
        };
        let rows = self.paint(size, pixels_per_point, clear, &primitives, dirty);
        // Keep egui's original allocations, including nested vertex and index buffers.
        // A texture released after this paint can no longer reproduce it on the next one.
        self.previous = textures.free.is_empty().then_some(Frame {
            size,
            scale: pixels_per_point,
            clear,
            primitives,
        });
        for id in &textures.free {
            self.textures.remove(id);
        }
        (&self.pixels, rows)
    }

    fn paint(
        &mut self,
        [width, height]: [usize; 2],
        pixels_per_point: f32,
        clear: Color32,
        primitives: &[ClippedPrimitive],
        dirty: Rect,
    ) -> Range<usize> {
        // Recompose every layer in the affected region, including unchanged
        // backgrounds and translucent overlays. Round outwards at fractional DPI.
        let left = (dirty.min.x * pixels_per_point).floor() as usize;
        let top = (dirty.min.y * pixels_per_point).floor() as usize;
        let right = ((dirty.max.x * pixels_per_point).ceil() as usize).min(width);
        let bottom = ((dirty.max.y * pixels_per_point).ceil() as usize).min(height);
        if left >= right || top >= bottom {
            return 0..0;
        }
        for y in top..bottom {
            self.pixels[y * width + left..y * width + right].fill(rgb(clear));
        }
        for primitive in primitives {
            let clip = match &primitive.primitive {
                Primitive::Clear(rect) => primitive.clip_rect.intersect(*rect),
                Primitive::Mesh(_) => primitive.clip_rect,
                // Graphics API callbacks cannot draw into the bitmap.
                Primitive::Callback(_) => continue,
            };
            let min = (clip.min * pixels_per_point).round();
            let max = (clip.max * pixels_per_point).round();
            let x0 = (min.x as usize).max(left);
            let y0 = (min.y as usize).max(top);
            let x1 = (max.x as usize).min(right);
            let y1 = (max.y as usize).min(bottom);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let Primitive::Mesh(mesh) = &primitive.primitive else {
                for y in y0..y1 {
                    self.pixels[y * width + x0..y * width + x1].fill(0);
                }
                continue;
            };
            let coverage = editor_coverage(mesh.texture_id);
            let source_id = if coverage.is_some() {
                TextureId::default()
            } else {
                mesh.texture_id
            };
            let texture = self.textures.get(&source_id);
            let atlas = source_id == TextureId::default();
            if texture.is_none() && !atlas {
                continue;
            }
            let mut target = Target {
                pixels: &mut self.pixels,
                width,
                x0,
                y0,
                x1,
                y1,
                texture,
                atlas,
            };
            if let Some(coverage) = coverage {
                target.mesh(
                    mesh,
                    pixels_per_point,
                    |alpha| coverage[usize::from(alpha)],
                    |texel: Color32| {
                        let alpha = texel.a();
                        if texel == Color32::from_white_alpha(alpha) {
                            Color32::from_white_alpha(coverage[usize::from(alpha)])
                        } else {
                            texel
                        }
                    },
                );
            } else {
                target.mesh(
                    mesh,
                    pixels_per_point,
                    std::convert::identity,
                    std::convert::identity,
                );
            }
        }
        top..bottom
    }
}

struct Texture {
    image: Arc<ColorImage>,
    options: TextureOptions,
}

impl Texture {
    fn patch(&mut self, x: usize, y: usize, patch: &ColorImage) {
        let stride = self.image.width();
        let w = patch.width();
        if w == 0
            || x.saturating_add(w) > stride
            || y.saturating_add(patch.height()) > self.image.height()
        {
            return;
        }
        let pixels = Arc::make_mut(&mut self.image).pixels_mut();
        for (dy, row) in patch.pixels().chunks_exact(w).enumerate() {
            let start = (y + dy) * stride + x;
            pixels[start..start + w].copy_from_slice(row);
        }
    }

    fn size(&self) -> Vec2 {
        vec2(self.image.width() as f32, self.image.height() as f32)
    }

    /// Coordinates are in texels. The center of the first texel is (0.5, 0.5).
    fn sample(&self, uv: Vec2, filter: TextureFilter) -> Color32 {
        let w = self.image.width();
        let h = self.image.height();
        if w == 0 || h == 0 {
            return Color32::TRANSPARENT;
        }
        let wrap = |value: isize, size: usize| -> usize {
            let n = size as isize;
            match self.options.wrap_mode {
                TextureWrapMode::ClampToEdge => value.clamp(0, n - 1) as usize,
                TextureWrapMode::Repeat => value.rem_euclid(n) as usize,
                TextureWrapMode::MirroredRepeat => {
                    let phase = value.rem_euclid(2 * n);
                    phase.min(2 * n - 1 - phase) as usize
                }
            }
        };
        let data = self.image.pixels();
        if filter == TextureFilter::Nearest {
            let x = wrap(uv.x.floor() as isize, w);
            let y = wrap(uv.y.floor() as isize, h);
            return data[y * w + x];
        }
        let p = uv - Vec2::splat(0.5);
        let base = p.floor();
        let t = p - base;
        let x0 = wrap(base.x as isize, w);
        let x1 = wrap((base.x + 1.0) as isize, w);
        let row = |y: f32| {
            let start = wrap(y as isize, h) * w;
            data[start + x0].lerp_to_gamma(data[start + x1], t.x)
        };
        row(base.y).lerp_to_gamma(row(base.y + 1.0), t.y)
    }
}

struct Target<'a> {
    pixels: &'a mut [u32],
    width: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    texture: Option<&'a Texture>,
    atlas: bool,
}

impl Target<'_> {
    fn mesh(
        &mut self,
        mesh: &Mesh,
        scale: f32,
        map_alpha: impl Fn(u8) -> u8,
        map_texel: impl Fn(Color32) -> Color32,
    ) {
        let vertex = |index: u32| {
            let mut v = mesh.vertices[index as usize];
            v.pos *= scale;
            v
        };
        let mut triangles = mesh.triangles().peekable();
        while let Some([i, j, k]) = triangles.next() {
            let [a, b, c] = [i, j, k].map(vertex);
            // Mesh::add_rect_with_uv emits these two triangles for each glyph.
            if let Some(&[u, v, w]) = triangles.peek()
                && u == k
                && v == j
                && self.quad(a, b, c, vertex(w), &map_alpha)
            {
                triangles.next();
            } else {
                self.triangle(a, b, c, &map_texel);
            }
        }
    }

    /// Fast path for flat rectangles and pixel-aligned 1:1 atlas copies.
    /// All other shapes, including rotated or scaled images, use triangle interpolation.
    fn quad(
        &mut self,
        a: Vertex,
        b: Vertex,
        c: Vertex,
        d: Vertex,
        map_alpha: impl Fn(u8) -> u8,
    ) -> bool {
        if a.color != b.color
            || a.color != c.color
            || a.color != d.color
            || b.pos != pos2(d.pos.x, a.pos.y)
            || c.pos != pos2(a.pos.x, d.pos.y)
            || b.uv != pos2(d.uv.x, a.uv.y)
            || c.uv != pos2(a.uv.x, d.uv.y)
            || a.pos.x > d.pos.x
            || a.pos.y > d.pos.y
        {
            return false;
        }
        let x0 = first_pixel(a.pos.x).max(self.x0);
        let y0 = first_pixel(a.pos.y).max(self.y0);
        let x1 = first_pixel(d.pos.x).min(self.x1);
        let y1 = first_pixel(d.pos.y).min(self.y1);
        if x0 >= x1 || y0 >= y1 {
            return true;
        }
        if a.uv == d.uv {
            let color = self.tint(a.uv) * a.color;
            for y in y0..y1 {
                let start = y * self.width;
                fill(&mut self.pixels[start + x0..start + x1], color);
            }
            return true;
        }
        let Some(texture) = self.texture else {
            return true;
        };
        let uv = a.uv.to_vec2() * texture.size();
        let end = d.uv.to_vec2() * texture.size();
        let offset = uv - a.pos.to_vec2();
        // At fractional DPI the normalized coordinates can be a few ulps off.
        if (offset - offset.round()).abs().max_elem() > 0.001
            || (end - d.pos.to_vec2() - offset.round()).abs().max_elem() > 0.001
        {
            return false;
        }
        let source = vec2(x0 as f32, y0 as f32) + offset.round();
        let sx = source.x as usize;
        let sy = source.y as usize;
        let image = &texture.image;
        if source.x < 0.0
            || source.y < 0.0
            || sx.saturating_add(x1 - x0) > image.width()
            || sy.saturating_add(y1 - y0) > image.height()
        {
            return false;
        }
        let adjust_coverage = !color_glyph_tint(a.color);
        for y in y0..y1 {
            let start = y * self.width;
            let dst = &mut self.pixels[start + x0..start + x1];
            let src = (sy + y - y0) * image.width() + sx;
            let row = &image.pixels()[src..src + dst.len()];
            for (pixel, &texel) in dst.iter_mut().zip(row) {
                if texel == Color32::TRANSPARENT {
                    continue;
                }
                // Monochrome glyphs store the same coverage in all four channels.
                let color = if texel == Color32::WHITE {
                    a.color
                } else if texel == Color32::from_white_alpha(texel.a()) {
                    let alpha = if adjust_coverage {
                        map_alpha(texel.a())
                    } else {
                        texel.a()
                    };
                    a.color.gamma_multiply_u8(alpha)
                } else {
                    a.color * texel
                };
                blend(pixel, color);
            }
        }
        true
    }

    fn tint(&self, uv: Pos2) -> Color32 {
        if self.atlas && uv == WHITE_UV {
            return Color32::WHITE;
        }
        match self.texture {
            Some(t) => t.sample(uv.to_vec2() * t.size(), t.options.magnification),
            None => Color32::TRANSPARENT,
        }
    }

    fn triangle(
        &mut self,
        mut a: Vertex,
        mut b: Vertex,
        mut c: Vertex,
        map_texel: impl Fn(Color32) -> Color32,
    ) {
        // Always traverse shared edges top to bottom, even for opposite winding.
        if a.pos.y > b.pos.y {
            std::mem::swap(&mut a, &mut b);
        }
        if b.pos.y > c.pos.y {
            std::mem::swap(&mut b, &mut c);
        }
        if a.pos.y > b.pos.y {
            std::mem::swap(&mut a, &mut b);
        }
        let y0 = first_pixel(a.pos.y).max(self.y0);
        let y1 = first_pixel(c.pos.y).min(self.y1);
        if y0 >= y1 {
            return;
        }
        let ab = b.pos - a.pos;
        let ac = c.pos - a.pos;
        let det = ab.x * ac.y - ab.y * ac.x;
        if det == 0.0 {
            return;
        }

        let same_uv = a.uv == b.uv && a.uv == c.uv;
        let same_color = a.color == b.color && a.color == c.color;
        let adjust_coverage = ![a.color, b.color, c.color]
            .into_iter()
            .all(color_glyph_tint);
        let tint = if same_uv {
            self.tint(a.uv)
        } else {
            Color32::WHITE
        };
        let flat = if tint == Color32::WHITE {
            a.color
        } else {
            a.color * tint
        };
        let texture = self.texture.filter(|_| !same_uv);
        if !same_uv && texture.is_none() {
            return;
        }
        let tex_size = texture.map_or(Vec2::ZERO, Texture::size);
        let uv = a.uv.to_vec2() * tex_size;
        let du = (b.uv - a.uv) * tex_size;
        let dv = (c.uv - a.uv) * tex_size;
        let filter = texture.map_or(TextureFilter::Nearest, |t| {
            let dx = (du * ac.y - dv * ab.y) / det;
            let dy = (dv * ab.x - du * ac.x) / det;
            if dx.length_sq().max(dy.length_sq()) > 1.0 {
                t.options.minification
            } else {
                t.options.magnification
            }
        });
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let edge = |p: Pos2, q: Pos2| p.x + (py - p.y) * (q.x - p.x) / (q.y - p.y);
            let x = edge(a.pos, c.pos);
            let other = if py < b.pos.y {
                edge(a.pos, b.pos)
            } else {
                edge(b.pos, c.pos)
            };
            let x0 = first_pixel(x.min(other)).max(self.x0);
            let x1 = first_pixel(x.max(other)).min(self.x1);
            if x0 >= x1 {
                continue;
            }
            let start = y * self.width;
            let row = &mut self.pixels[start + x0..start + x1];
            if same_color && same_uv {
                fill(row, flat);
                continue;
            }
            for (i, pixel) in row.iter_mut().enumerate() {
                let p = pos2((x0 + i) as f32 + 0.5, py) - a.pos;
                let u = (p.x * ac.y - p.y * ac.x) / det;
                let v = (p.y * ab.x - p.x * ab.y) / det;
                let mut color = flat;
                if !same_color {
                    let channel = |i: usize| {
                        ((1.0 - u - v) * a.color[i] as f32
                            + u * b.color[i] as f32
                            + v * c.color[i] as f32
                            + 0.5) as u8
                    };
                    color = Color32::from_rgba_premultiplied(
                        channel(0),
                        channel(1),
                        channel(2),
                        channel(3),
                    );
                    if tint != Color32::WHITE {
                        color = color * tint;
                    }
                }
                if let Some(t) = texture {
                    let texel = t.sample(uv + du * u + dv * v, filter);
                    color = color
                        * if adjust_coverage {
                            map_texel(texel)
                        } else {
                            texel
                        };
                }
                blend(pixel, color);
            }
        }
    }
}

/// Half-open spans at pixel centers avoid double-blending a shared diagonal.
fn first_pixel(edge: f32) -> usize {
    (edge - 0.5).ceil() as usize
}

fn rgb(c: Color32) -> u32 {
    u32::from_be_bytes([0, c.r(), c.g(), c.b()])
}

fn fill(row: &mut [u32], color: Color32) {
    if color.a() == 255 {
        row.fill(rgb(color));
    } else if color != Color32::TRANSPARENT {
        for pixel in row {
            blend(pixel, color);
        }
    }
}

/// egui blends in premultiplied gamma space, including additive colors (alpha zero).
fn blend(pixel: &mut u32, color: Color32) {
    if color.a() == 255 {
        *pixel = rgb(color);
    } else if color != Color32::TRANSPARENT {
        let [_, r, g, b] = pixel.to_be_bytes();
        *pixel = rgb(Color32::from_rgb(r, g, b).gamma_multiply_u8(255 - color.a()) + color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, epaint::ImageDelta};

    fn rect(w: f32, h: f32) -> Rect {
        Rect::from_min_max(Pos2::ZERO, pos2(w, h))
    }

    fn clipped(mesh: Mesh) -> ClippedPrimitive {
        ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(mesh),
        }
    }

    #[test]
    fn caches_the_submitted_buffers_and_reuses_bitmap_storage() {
        let mut raster = Raster::default();
        let delta = TexturesDelta::default();
        let mut bitmap = None;
        for (size, clip, color, rows) in [
            ([12, 10], Rect::EVERYTHING, Color32::RED, 0..10),
            ([12, 10], Rect::EVERYTHING, Color32::RED, 0..0),
            ([12, 10], Rect::EVERYTHING, Color32::BLUE, 0..4),
            ([12, 10], rect(4., 2.), Color32::BLUE, 0..4),
            ([6, 5], rect(4., 2.), Color32::BLUE, 0..5),
        ] {
            let mut mesh = Mesh::default();
            mesh.add_colored_rect(rect(5., 4.), color);
            let vertices = mesh.vertices.as_ptr();
            let indices = mesh.indices.as_ptr();
            let mut items = vec![clipped(mesh)];
            items[0].clip_rect = clip;
            let outer = items.as_ptr();
            let (pixels, changed) = raster.render_damage(size, 1., Color32::BLACK, items, &delta);
            assert_eq!(changed, rows);
            assert_eq!(pixels[0], rgb(color));
            assert_eq!(pixels.as_ptr(), *bitmap.get_or_insert(pixels.as_ptr()));
            let cached = &raster.previous.as_ref().unwrap().primitives;
            assert_eq!(cached.as_ptr(), outer);
            let Primitive::Mesh(mesh) = &cached[0].primitive else {
                panic!("missing mesh")
            };
            assert_eq!(mesh.vertices.as_ptr(), vertices);
            assert_eq!(mesh.indices.as_ptr(), indices);
        }
    }

    #[test]
    fn local_updates_match_a_full_repaint_under_translucent_layers() {
        let mut raster = Raster::default();
        let delta = TexturesDelta::default();
        let size = [32, 30];
        let clear = Color32::from_rgb(23, 28, 48);
        // Add, recolor, move and remove the middle of one batched mesh.
        for (hover, rows) in [
            (None, 0..30),
            (None, 0..0),
            (Some((3.25, Color32::BLUE)), 4..9),
            (Some((3.25, Color32::GREEN)), 4..9),
            (Some((12.0, Color32::GREEN)), 4..20),
            (None, 15..20),
            (None, 0..0),
        ] {
            let mut mesh = Mesh::default();
            mesh.add_colored_rect(rect(26.0, 24.0), Color32::from_black_alpha(42));
            if let Some((y, color)) = hover {
                mesh.add_colored_rect(rect(8.0, 3.75).translate(vec2(4.0, y)), color);
            }
            mesh.add_colored_rect(rect(9.0, 22.0), Color32::from_white_alpha(104));
            let items = [clipped(mesh)];
            let (actual, changed) = raster.render_damage(size, 1.25, clear, items.to_vec(), &delta);
            assert_eq!(changed, rows);
            assert_eq!(
                actual,
                Raster::default().render(size, 1.25, clear, &items, &delta)
            );
        }
    }

    #[test]
    fn clip_changes_and_removed_layers_clear_the_old_footprint() {
        let mut raster = Raster::default();
        let delta = TexturesDelta::default();
        let mut mesh = Mesh::default();
        mesh.add_colored_rect(rect(12.0, 10.0), Color32::RED);
        let mut layer = clipped(mesh);
        let erase = ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Clear(rect(3.0, 5.0)),
        };
        let first = vec![layer.clone(), erase];
        layer.clip_rect = Rect::from_min_max(pos2(5., 3.), pos2(10., 9.));
        for items in [first, vec![layer], Vec::new()] {
            let actual = raster.render([12, 10], 1.0, Color32::BLUE, &items, &delta);
            assert_eq!(
                actual,
                Raster::default().render([12, 10], 1.0, Color32::BLUE, &items, &delta)
            );
        }
    }

    #[test]
    fn texture_scale_clear_and_size_invalidate_identical_geometry() {
        let mut raster = Raster::default();
        let id = TextureId::Managed(7);
        let mut mesh = Mesh::with_texture(id);
        mesh.add_rect_with_uv(rect(1., 1.), rect(1., 1.), Color32::WHITE);
        let items = [clipped(mesh)];
        let mut delta = TexturesDelta::default();
        delta.push(
            id,
            ImageDelta::full(
                ColorImage::filled([1, 1], Color32::RED),
                TextureOptions::NEAREST,
            ),
        );
        raster.render([3, 2], 1., Color32::BLACK, &items, &delta);
        let mut patch = TexturesDelta::default();
        patch.push(
            id,
            ImageDelta::partial(
                [0, 0],
                ColorImage::filled([1, 1], Color32::BLUE),
                TextureOptions::NEAREST,
            ),
        );
        let (pixels, rows) =
            raster.render_damage([3, 2], 1., Color32::BLACK, items.to_vec(), &patch);
        assert_eq!(rows, 0..2);
        assert_eq!(pixels, &[0xff, 0, 0, 0, 0, 0]);
        for (size, scale, clear) in [
            ([3, 2], 2., Color32::BLACK),
            ([3, 2], 2., Color32::RED),
            ([2, 3], 2., Color32::RED),
        ] {
            let (_, rows) = raster.render_damage(
                size,
                scale,
                clear,
                items.to_vec(),
                &TexturesDelta::default(),
            );
            assert_eq!(rows, 0..size[1]);
        }
        delta.clear();
        patch.clear();
    }

    #[test]
    fn scales_scissors_and_clears_in_paint_order() {
        let mut mesh = Mesh::default();
        mesh.add_colored_rect(rect(1.5, 1.0), Color32::RED);
        let mut item = clipped(mesh);
        item.clip_rect = Rect::from_min_max(pos2(0.5, -1.0), pos2(5.0, 5.0));
        let clear = ClippedPrimitive {
            clip_rect: rect(1.0, 1.0),
            primitive: Primitive::Clear(Rect::from_min_max(pos2(0.0, 0.5), pos2(4.0, 8.0))),
        };
        let mut raster = Raster::default();
        let pixels = raster.render(
            [4, 2],
            2.0,
            Color32::BLUE,
            &[item, clear],
            &TexturesDelta::default(),
        );
        assert_eq!(
            pixels,
            &[0xff, 0xff0000, 0xff0000, 0xff, 0, 0, 0xff0000, 0xff]
        );
    }

    #[test]
    fn opposite_winding_blends_the_shared_diagonal_once() {
        let mut mesh = Mesh::default();
        mesh.add_colored_rect(
            rect(3.0, 3.0),
            Color32::from_rgba_premultiplied(128, 0, 0, 128),
        );
        mesh.indices = vec![0, 1, 3, 0, 2, 3];
        mesh.add_colored_rect(rect(1.0, 1.0), Color32::from_rgb_additive(0, 16, 200));
        let mut raster = Raster::default();
        let pixels = raster.render(
            [3, 3],
            1.0,
            Color32::BLUE,
            &[clipped(mesh)],
            &TexturesDelta::default(),
        );
        assert_eq!(pixels[0], 0x8010ff);
        assert_eq!(pixels[1..], [0x80007f; 8]);
    }

    #[test]
    fn interpolates_vertex_color_at_pixel_centers() {
        let mut mesh = Mesh::default();
        mesh.colored_vertex(Pos2::ZERO, Color32::RED);
        mesh.colored_vertex(pos2(2.0, 0.0), Color32::GREEN);
        mesh.colored_vertex(pos2(0.0, 2.0), Color32::BLUE);
        mesh.add_triangle(0, 1, 2);
        let mut raster = Raster::default();
        let pixels = raster.render(
            [2, 2],
            1.0,
            Color32::BLACK,
            &[clipped(mesh)],
            &TexturesDelta::default(),
        );
        assert_eq!(pixels, &[0x804040, 0, 0, 0]);
    }

    #[test]
    fn clips_and_tints_atlas_texels_after_partial_updates() {
        let mut raster = Raster::default();
        let mut delta = TexturesDelta::default();
        let id = TextureId::default();
        let image = ColorImage::filled([4, 2], Color32::TRANSPARENT);
        delta.push(id, ImageDelta::full(image, TextureOptions::LINEAR));
        raster.render([0, 0], 1.0, Color32::BLACK, &[], &delta);

        let mut updates = TexturesDelta::default();
        let mask = ColorImage::new([1, 2], vec![Color32::WHITE, Color32::from_white_alpha(128)]);
        updates.push(
            id,
            ImageDelta::partial([2, 0], mask, TextureOptions::LINEAR),
        );
        let mut glyph = Mesh::default();
        glyph.add_rect_with_uv(
            rect(3.0, 2.0),
            Rect::from_min_max(pos2(0.25, 0.0), pos2(1.0, 1.0)),
            Color32::GREEN,
        );
        let mut item = clipped(glyph);
        item.clip_rect = Rect::from_min_max(pos2(1.0, 0.0), pos2(3.0, 2.0));
        let pixels = raster.render([3, 2], 1.0, Color32::BLUE, &[item], &updates);
        assert_eq!(pixels, &[0xff, 0xff00, 0xff, 0xff, 0x807f, 0xff]);
        delta.clear();
        updates.clear();
    }

    #[test]
    fn scaled_images_use_the_correct_filter_and_live_until_frame_end() {
        let id = TextureId::Managed(42);
        let mut raster = Raster::default();
        let mut delta = TexturesDelta::default();
        let image = ColorImage::new([2, 1], vec![Color32::RED, Color32::BLUE]);
        let options = TextureOptions {
            minification: TextureFilter::Nearest,
            ..TextureOptions::LINEAR
        };
        delta.push(id, ImageDelta::full(image, options));
        delta.free(id);
        let mut mesh = Mesh::with_texture(id);
        mesh.add_rect_with_uv(rect(3.0, 1.0), rect(1.0, 1.0), Color32::WHITE);
        mesh.add_rect_with_uv(
            rect(1.0, 1.0).translate(vec2(3.0, 0.0)),
            rect(1.0, 1.0),
            Color32::WHITE,
        );
        let items = [clipped(mesh)];
        let pixels = raster.render([4, 1], 1.0, Color32::BLACK, &items, &delta);
        assert_eq!(pixels, &[0xff0000, 0x800080, 0xff, 0xff]);
        let pixels = raster.render(
            [4, 1],
            1.0,
            Color32::BLACK,
            &items,
            &TexturesDelta::default(),
        );
        assert_eq!(pixels, &[0; 4]);
        delta.clear();
    }
}
