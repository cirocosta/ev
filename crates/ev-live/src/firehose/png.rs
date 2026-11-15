//! A generated picture for the blobs the firehose "holds": a small PNG
//! whose colors follow the reference, so two references look different
//! and one reference always gives the same bytes. It is written with
//! stored (uncompressed) deflate blocks, which every decoder reads, so
//! the data plane needs no image library.

/// The side lengths of a generated picture.
pub const SIZE: (u32, u32) = (160, 100);

/// A picture for `reference`.
pub fn picture(reference: &str) -> Vec<u8> {
    let seed = reference.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    let (w, h) = SIZE;
    let tint = |shift: u32| u8::try_from((seed >> shift) & 0xff).unwrap_or(0);
    let (r0, g0, b0) = (tint(0), tint(8), tint(16));
    let mut raw = Vec::with_capacity((h * (w * 3 + 1)) as usize);
    for y in 0..h {
        // each row starts with the filter type "none"
        raw.push(0);
        for x in 0..w {
            let (fx, fy) = (x * 255 / (w - 1), y * 255 / (h - 1));
            let cell = ((x / 20 + y / 20) & 1) * 24;
            let channel = |base: u8, ramp: u32| {
                u8::try_from((u32::from(base) / 2 + ramp).min(255)).unwrap_or(255)
            };
            raw.push(channel(r0, fx / 2 + cell));
            raw.push(channel(g0, fy / 2));
            raw.push(channel(b0, (fx + fy) / 4 + cell));
        }
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&w.to_be_bytes());
    header.extend_from_slice(&h.to_be_bytes());
    // 8 bits, color type 2 (RGB), default compression, filter, no interlace
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, *b"IHDR", &header);
    chunk(&mut out, *b"IDAT", &zlib_stored(&raw));
    chunk(&mut out, *b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// `data` as a zlib stream of stored blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut blocks = data.chunks(65_535).peekable();
    while let Some(block) = blocks.next() {
        out.push(u8::from(blocks.peek().is_none()));
        let len = u16::try_from(block.len()).unwrap_or(u16::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(block);
    }
    let (mut a, mut b) = (1_u32, 0_u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0_u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_a_png_with_its_size_and_valid_checksums() {
        let bytes = picture("0123abcd");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        // walk the chunks: each has a valid CRC; IHDR holds the size
        let (mut at, mut kinds) = (8, Vec::new());
        while at < bytes.len() {
            let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            let body = &bytes[at + 4..at + 8 + len];
            let crc = u32::from_be_bytes(bytes[at + 8 + len..at + 12 + len].try_into().unwrap());
            assert_eq!(crc32(body), crc, "{:?}", &body[..4]);
            kinds.push(String::from_utf8_lossy(&body[..4]).into_owned());
            if &body[..4] == b"IHDR" {
                let w = u32::from_be_bytes(body[4..8].try_into().unwrap());
                let h = u32::from_be_bytes(body[8..12].try_into().unwrap());
                assert_eq!((w, h), SIZE);
            }
            at += 12 + len;
        }
        assert_eq!(kinds, ["IHDR", "IDAT", "IEND"]);
    }

    #[test]
    fn a_reference_gives_the_same_picture_and_two_differ() {
        assert_eq!(picture("aa"), picture("aa"));
        assert_ne!(picture("aa"), picture("bb"));
    }

    #[test]
    fn the_crc_matches_the_known_value_of_the_check_string() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
