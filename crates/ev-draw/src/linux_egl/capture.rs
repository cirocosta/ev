//! Opt-in Linux diagnostic renderer: retained Desk OpenGL, no window server.
use super::{GraphicsConfig, draw::RetainedGl, sdl::Sdl};
use crate::{color::Palette, frame::Frame};

pub struct Offscreen {
    renderer: RetainedGl,
    // Drop the renderer (and its checkout) before destroying SDL.
    _window: Sdl,
}

impl Offscreen {
    pub fn new(config: GraphicsConfig) -> Result<Self, String> {
        let (w, h) = config.pixel_size;
        let (window, checkout) = Sdl::new_offscreen(w, h)?;
        let renderer =
            RetainedGl::from_checkout(checkout, config.blocks, config.arena, config.atlas, w, h)?
                .with_images(config.images);
        Ok(Self {
            renderer,
            _window: window,
        })
    }

    /// Completion here is renderer completion, not display presentation.
    pub fn render(&mut self, frame: &Frame, palette: &Palette) -> Result<(), String> {
        self.renderer
            .try_draw_reserved(frame, palette, None)?
            .ok_or("offscreen frame not admitted")?;
        self.renderer.finish_pending()?;
        Ok(())
    }

    pub fn pixels(&self, rgba: &mut [u8]) -> Result<(), String> {
        self.renderer.read_rgba(rgba)
    }
}
