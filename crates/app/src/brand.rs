use egui::{ColorImage, Context, Image, Pos2, Rect, TextureHandle, TextureOptions, Ui, Vec2};

const SMALL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo-64.rgba"));
const LARGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo-256.rgba"));

pub fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: LARGE.to_vec(),
        width: 256,
        height: 256,
    }
}

pub struct Logo {
    small: TextureHandle,
    large: TextureHandle,
}

impl Logo {
    pub fn new(ctx: &Context) -> Self {
        let load = |name, size, pixels| {
            ctx.load_texture(
                name,
                ColorImage::from_rgba_unmultiplied([size, size], pixels),
                TextureOptions::LINEAR,
            )
        };
        Self {
            small: load("DBear header", 64, SMALL),
            large: load("DBear", 256, LARGE),
        }
    }

    pub fn paint(&self, ui: &Ui, center: Pos2, size: f32) {
        let texture = if size * ui.ctx().pixels_per_point() <= 64. {
            &self.small
        } else {
            &self.large
        };
        Image::new(texture).paint_at(ui, Rect::from_center_size(center, Vec2::splat(size)));
    }
}
