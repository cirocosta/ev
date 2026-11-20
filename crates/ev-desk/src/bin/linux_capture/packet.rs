//! Diagnostic packed replay of one actual Desk Frame. Not on a shipped path.

use std::io::Write;

use ev_draw::atlas::SlotEntry;
use ev_draw::color::{Palette, Rgba};
use ev_draw::frame::Slot;
use ev_draw::instance::Instance;

pub struct Packet {
    rows: Vec<u8>,
    unsupported: bool,
    palette: Palette,
    clear: Rgba,
    scale: f32,
}

impl Packet {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            unsupported: false,
            palette: Palette::default(),
            clear: Rgba::TRANSPARENT,
            scale: 1.0,
        }
    }

    pub fn begin(&mut self, palette: &Palette, clear: Rgba, scale: f32, images: usize) {
        self.rows.clear();
        self.unsupported = images != 0;
        self.palette.clone_from(palette);
        self.clear = clear;
        self.scale = scale;
    }

    pub fn push(&mut self, item: Instance, slot: Slot, entry: Option<&SlotEntry>) {
        if item.flags() & ev_draw::instance::SEGMENT != 0 {
            self.unsupported = true;
            return;
        }
        if entry.is_some_and(|entry| entry.kind != 0 || entry.page != 0) {
            self.unsupported = true;
            return;
        }
        for v in item.rect {
            self.rows.extend_from_slice(&v.to_le_bytes());
        }
        for v in [item.fill, item.border, item.glyph, item.shape] {
            self.rows.extend_from_slice(&v.to_le_bytes());
        }
        for v in [slot.offset[0], slot.offset[1], slot.opacity, 0.0] {
            self.rows.extend_from_slice(&v.to_le_bytes());
        }
        for v in slot.clip {
            self.rows.extend_from_slice(&v.to_le_bytes());
        }
        let bounds = entry.map_or([0; 4], |g| [g.x, g.y, g.w, g.h]);
        for v in bounds {
            self.rows.extend_from_slice(&u32::from(v).to_le_bytes());
        }
    }

    pub fn write(
        &self,
        mut out: impl Write,
        w: usize,
        h: usize,
        mask: Option<(usize, &[u8])>,
    ) -> std::io::Result<()> {
        if self.unsupported {
            return Err(std::io::Error::other(
                "replay supports one mask page and no segments or separate images",
            ));
        }
        let (side, bytes) = mask.unwrap_or((1, &[0]));
        out.write_all(b"EVGL0001")?;
        for n in [w, h, side, self.rows.len() / 80] {
            out.write_all(
                &u32::try_from(n)
                    .map_err(std::io::Error::other)?
                    .to_le_bytes(),
            )?;
        }
        out.write_all(&self.scale.to_le_bytes())?;
        out.write_all(&self.clear.pack().to_le_bytes())?;
        for color in self.palette.colors {
            out.write_all(&color.pack().to_le_bytes())?;
        }
        out.write_all(bytes)?;
        out.write_all(&self.rows)?;
        out.flush()
    }
}
