//! Binary media for the session-scoped voice room protocol.

pub const CAPABILITY: &str = "voice-room-v1";
/// Native room journal records carry room and line identity.
pub const JOURNAL_IDENTITY: &str = "voice-room-journal-identity-v1";
pub const VERSION: u32 = 1;
pub const FORMAT: &str = "pcm_s16le_24000_mono_20ms";
pub const PCM_BYTES: usize = 960;
pub const PACKET_BYTES: usize = 16 + PCM_BYTES;

/// The destination owner's local Realtime configuration, not a reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Ready,
    Disabled,
}

/// One utterance in a native room. The owning transcript scopes this key to
/// one server and session.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LineKey {
    pub room: String,
    pub generation: u64,
    pub id: String,
}

impl LineKey {
    pub fn new(room: &str, generation: u64, id: &str) -> Option<Self> {
        (!room.is_empty() && generation > 0 && !id.is_empty()).then(|| Self {
            room: room.to_owned(),
            generation,
            id: id.to_owned(),
        })
    }
}

pub struct Packet<'a> {
    pub sequence: u64,
    pub epoch: u64,
    pub pcm: &'a [u8; PCM_BYTES],
}

impl<'a> Packet<'a> {
    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        let bytes: &[u8; PACKET_BYTES] = bytes.try_into().ok()?;
        let (sequence, rest) = bytes.split_first_chunk::<8>()?;
        let (epoch, pcm) = rest.split_first_chunk::<8>()?;
        let sequence = u64::from_le_bytes(*sequence);
        (sequence != 0).then_some(Self {
            sequence,
            epoch: u64::from_le_bytes(*epoch),
            pcm: pcm.try_into().ok()?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(PACKET_BYTES);
        bytes.extend_from_slice(&self.sequence.to_le_bytes());
        bytes.extend_from_slice(&self.epoch.to_le_bytes());
        bytes.extend_from_slice(self.pcm);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_voice_event_has_no_identity() {
        let raw = serde_json::json!({"action":"utterance","role":"assistant","text":"Okay","by":"client"});
        let voice: crate::Voice = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            (
                voice.room.as_ref(),
                voice.generation,
                voice.utterance_id.as_ref()
            ),
            (None, None, None)
        );
        assert_eq!(serde_json::to_value(voice).unwrap(), raw);
    }

    #[test]
    fn fixture_bytes_and_length() {
        let pcm = [0x7f; PCM_BYTES];
        let frame = Packet {
            sequence: 0x102,
            epoch: 3,
            pcm: &pcm,
        }
        .encode();
        assert_eq!(
            &frame[..16],
            &[2, 1, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0]
        );
        let decoded = Packet::decode(&frame).unwrap();
        assert_eq!(
            (decoded.sequence, decoded.epoch, decoded.pcm),
            (0x102, 3, &pcm)
        );
        assert!(Packet::decode(&frame[..975]).is_none());
    }
}
