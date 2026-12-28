//! Pure PCM and WAV helpers shared by capture and transport.

use crate::Error;

pub const SAMPLE_RATE: u32 = 24_000;
pub const FRAME_BYTES: usize = 960;
pub const MAX_INPUT_BYTES: usize = 48 << 20;
#[cfg(target_os = "macos")]
const WAV_FORMAT: &str = "voice input must be a WAV file of PCM16 mono at 24 kHz; convert one with: afconvert -f WAVE -d LEI16@24000 -c 1 IN OUT.wav";
#[cfg(not(target_os = "macos"))]
const WAV_FORMAT: &str = "voice input must be a WAV file of PCM16 mono at 24 kHz; convert one with: ffmpeg -i IN -ac 1 -ar 24000 -c:a pcm_s16le OUT.wav";

pub fn parse_wav(data: &[u8]) -> Result<Vec<u8>, Error> {
    if data.len() > MAX_INPUT_BYTES {
        return Err("voice input is too long".into());
    }
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(WAV_FORMAT.into());
    }
    // chunks start inside the RIFF container; 0 and u32::MAX are streaming
    // writers' placeholders for an unknown size. Some writers leave a chunk
    // out of the size, so a chunk may run past the declared end.
    let declared = u32::from_le_bytes(data[4..8].try_into()?);
    let container = if declared == 0 || declared == u32::MAX {
        data.len()
    } else {
        (declared as usize).saturating_add(8).min(data.len())
    };
    let mut valid = false;
    let mut pcm = None;
    let mut offset = 12;
    while offset < container && offset + 8 <= data.len() {
        let raw = u32::from_le_bytes(data[offset + 4..offset + 8].try_into()?);
        let start = offset + 8;
        // a streamed data chunk runs to the end of the file.
        let size = if &data[offset..offset + 4] == b"data" && (raw == 0 || raw == u32::MAX) {
            data.len() - start
        } else {
            raw as usize
        };
        let end = start
            .checked_add(size)
            .filter(|&end| end <= data.len())
            .ok_or(WAV_FORMAT)?;
        let chunk = &data[start..end];
        match &data[offset..offset + 4] {
            b"fmt " => {
                valid = chunk.len() >= 16
                    && chunk[..2] == [1, 0]
                    && chunk[2..4] == [1, 0]
                    && chunk[4..8] == SAMPLE_RATE.to_le_bytes()
                    && chunk[14..16] == [16, 0];
            }
            b"data" => pcm = Some(chunk),
            _ => {}
        }
        offset = end.checked_add(size % 2).ok_or(WAV_FORMAT)?;
    }
    let pcm = pcm
        .filter(|pcm| !pcm.is_empty() && pcm.len() % 2 == 0)
        .ok_or(WAV_FORMAT)?;
    if !valid {
        return Err(WAV_FORMAT.into());
    }
    Ok(pcm.to_vec())
}

pub fn wav_header(size: u32) -> [u8; 44] {
    let mut h = [0_u8; 44];
    h[..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&size.saturating_add(36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16_u32.to_le_bytes());
    h[20..22].copy_from_slice(&1_u16.to_le_bytes());
    h[22..24].copy_from_slice(&1_u16.to_le_bytes());
    h[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2_u16.to_le_bytes());
    h[34..36].copy_from_slice(&16_u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&size.to_le_bytes());
    h
}

pub fn level(pcm: &[u8]) -> f64 {
    if pcm.len() < 2 {
        return 0.0;
    }
    let sum = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|v| {
            let s = f64::from(i16::from_le_bytes([v[0], v[1]])) / 32768.0;
            s * s
        })
        .sum::<f64>();
    (sum / f64::from(u32::try_from(pcm.len() / 2).unwrap_or(u32::MAX)))
        .sqrt()
        .min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wav_rejects_wrong_format_truncation_and_odd_pcm() {
        let mut bytes = wav_header(4).to_vec();
        bytes.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(parse_wav(&bytes).unwrap(), [1, 2, 3, 4]);
        assert!(parse_wav(&bytes[..46]).is_err());
        bytes[22] = 2;
        assert!(parse_wav(&bytes).is_err());
        bytes[22] = 1;
        bytes[40..44].copy_from_slice(&3_u32.to_le_bytes());
        assert!(parse_wav(&bytes).is_err());
    }
    #[test]
    fn wav_respects_its_container_and_streaming_placeholders() {
        let mut bytes = wav_header(4).to_vec();
        bytes.extend_from_slice(&[1, 2, 3, 4]);
        // data past the RIFF container is not a chunk.
        let mut trailing = bytes.clone();
        trailing.extend_from_slice(b"junk\xff\xff\xff\x7f");
        assert_eq!(parse_wav(&trailing).unwrap(), [1, 2, 3, 4]);
        // a RIFF size that ends inside the data chunk still reads all of it.
        let mut undercounted = bytes.clone();
        undercounted[4..8].copy_from_slice(&30_u32.to_le_bytes());
        assert_eq!(parse_wav(&undercounted).unwrap(), [1, 2, 3, 4]);
        // streaming writers' placeholders mean "to the end".
        for placeholder in [0, u32::MAX] {
            let mut streamed = bytes.clone();
            streamed[4..8].copy_from_slice(&placeholder.to_le_bytes());
            streamed[40..44].copy_from_slice(&placeholder.to_le_bytes());
            assert_eq!(parse_wav(&streamed).unwrap(), [1, 2, 3, 4], "{placeholder}");
        }
    }
    #[test]
    fn rms_handles_empty_signed_extremes_and_odd_tail() {
        assert_eq!(level(&[]), 0.0);
        assert_eq!(level(&[0]), 0.0);
        assert_eq!(level(&[0, 128, 0]), 1.0);
        assert_eq!(level(&[0, 0, 0, 64]), (0.125_f64).sqrt());
    }
}
pub mod device;
mod microphone;
pub use microphone::{MicrophoneLease, room_owns_microphone};
