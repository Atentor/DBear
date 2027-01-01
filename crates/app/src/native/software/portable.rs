use softbuffer::{Context, Rect, SoftBufferError, Surface};
use std::{io, num::NonZeroU32, ops::Range, rc::Rc};
use winit::window::Window;

pub(super) struct Presenter {
    surface: Surface<Rc<Window>, Rc<Window>>,
    size: [usize; 2],
    last_damage: Range<usize>,
}

impl Presenter {
    pub(super) fn new(window: Rc<Window>) -> Result<Self, SoftBufferError> {
        let context = Context::new(window.clone())?;
        Ok(Self {
            surface: Surface::new(&context, window)?,
            size: [0, 0],
            last_damage: 0..0,
        })
    }

    pub(super) fn present(
        &mut self,
        size: [usize; 2],
        pixels: &[u32],
        damage: Range<usize>,
    ) -> io::Result<()> {
        // Window sizes originate as u32 and the caller skips empty surfaces.
        let width = NonZeroU32::new(size[0] as u32).unwrap();
        let height = NonZeroU32::new(size[1] as u32).unwrap();
        if size != self.size {
            self.surface.resize(width, height).map_err(surface_error)?;
            self.size = size;
            self.last_damage = 0..size[1];
        }
        let window = self.surface.window().clone();
        let mut buffer = self.surface.buffer_mut().map_err(surface_error)?;
        // A reused back buffer can be a frame older than the displayed one.
        let rows = match buffer.age() {
            1 => damage.clone(),
            2 => self.last_damage.start.min(damage.start)..self.last_damage.end.max(damage.end),
            _ => 0..size[1],
        };
        let span = rows.start * size[0]..rows.end * size[0];
        buffer[span.clone()].copy_from_slice(&pixels[span]);
        window.pre_present_notify();
        buffer
            .present_with_damage(&[Rect {
                x: 0,
                y: damage.start as u32,
                width,
                height: NonZeroU32::new(damage.len() as u32).unwrap(),
            }])
            .map_err(surface_error)?;
        self.last_damage = damage;
        Ok(())
    }
}

fn surface_error(error: SoftBufferError) -> io::Error {
    io::Error::other(error.to_string())
}
