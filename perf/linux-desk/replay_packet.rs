//! Bounded decoder for local renderer fixtures, shared by the two probes.
use std::io::{self, Read};
use std::path::Path;

const HEADER: usize = 32 + 256 * 4;
const MAX_BYTES: u64 = 48 * 1024 * 1024;
pub const STRIDE: usize = 80;

pub struct Packet {
    bytes: Vec<u8>,
    mask_end: usize,
    pub w: i32,
    pub h: i32,
    pub side: i32,
    pub scale: f32,
    pub clear: [f32; 4],
    pub palette: [[f32; 4]; 256],
}

impl Packet {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        if !cfg!(target_endian = "little") {
            return Err(io::Error::other("packet replay needs a little-endian host"));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() < HEADER || bytes.len() as u64 > MAX_BYTES || &bytes[..8] != b"EVGL0001" {
            return Err(io::Error::other("invalid packet header/size"));
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let [w, h, side, rows] = [word(8), word(12), word(16), word(20)];
        let scale = f32::from_bits(word(24));
        if [w, h, side].into_iter().any(|n| !(1..=4096).contains(&n))
            || !(1..=200_000).contains(&rows)
            || !scale.is_finite()
            || !(0.5..=4.0).contains(&scale)
        {
            return Err(io::Error::other("packet exceeds probe limits"));
        }
        let mask_end = HEADER + side as usize * side as usize;
        if bytes.len() != mask_end + rows as usize * STRIDE {
            return Err(io::Error::other("invalid packet length"));
        }
        for row in bytes[mask_end..].chunks_exact(STRIDE) {
            let xywh = |i: usize| u32::from_le_bytes(row[i..i + 4].try_into().unwrap());
            let (x, y, w, h) = (xywh(64), xywh(68), xywh(72), xywh(76));
            if x.saturating_add(w) > side || y.saturating_add(h) > side {
                return Err(io::Error::other("invalid atlas bounds"));
            }
        }
        let rgba = |word: u32| word.to_le_bytes().map(|byte| f32::from(byte) / 255.0);
        let clear = rgba(word(28));
        let palette = std::array::from_fn(|i| rgba(word(32 + i * 4)));
        Ok(Self {
            bytes,
            mask_end,
            w: w as i32,
            h: h as i32,
            side: side as i32,
            scale,
            clear,
            palette,
        })
    }

    pub fn mask(&self) -> &[u8] {
        &self.bytes[HEADER..self.mask_end]
    }

    pub fn rows(&self) -> &[u8] {
        &self.bytes[self.mask_end..]
    }

    pub fn count(&self) -> i32 {
        i32::try_from(self.rows().len() / STRIDE).unwrap()
    }
}
