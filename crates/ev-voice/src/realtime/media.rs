//! Bounded RTP reorder window, loss concealment and output epoch rejection.
use super::Session;
use crate::Error;
use std::{collections::HashMap, sync::Weak, time::Duration};
use webrtc::{rtp::packet::Packet, track::track_remote::TrackRemote};

pub(super) async fn decode_track(session: Weak<Session>, track: std::sync::Arc<TrackRemote>) {
    let Some(owner) = session.upgrade() else {
        return;
    };
    let cancel = owner.cancellation();
    let epoch = owner.audio_epoch();
    drop(owner);
    let Ok(mut buffer) = PacketBuffer::new(epoch) else {
        if let Some(owner) = session.upgrade() {
            owner.fail("initialize voice output decoder failed").await;
        }
        return;
    };
    loop {
        let Some(owner) = session.upgrade() else {
            return;
        };
        buffer.reset(owner.audio_epoch());
        let read_epoch = buffer.epoch;
        drop(owner);
        let result = tokio::select! {()=cancel.cancelled()=>return,result=tokio::time::timeout(Duration::from_millis(60),track.read_rtp())=>result};
        let Some(owner) = session.upgrade() else {
            return;
        };
        if owner.audio_epoch() != read_epoch {
            buffer.reset(owner.audio_epoch());
            continue;
        }
        match result {
            Ok(Ok((packet, _))) => {
                if buffer.add(packet) {
                    buffer.drain(&owner, false).await;
                }
            }
            Err(_) => {
                buffer.drain(&owner, true).await;
                buffer.flush(&owner).await;
                buffer.started = true;
            }
            Ok(Err(_)) => {
                buffer.drain(&owner, true).await;
                buffer.flush(&owner).await;
                if !cancel.is_cancelled() {
                    owner.fail("read voice output audio failed").await;
                }
                return;
            }
        }
    }
}
struct PacketBuffer {
    epoch: u64,
    packets: HashMap<u16, Packet>,
    expected: u16,
    pending: Vec<u8>,
    frame_samples: usize,
    expected_timestamp: u32,
    started: bool,
    seeded: bool,
    decoder: opus::Decoder,
}
impl PacketBuffer {
    fn new(epoch: u64) -> Result<Self, Error> {
        Ok(Self {
            epoch,
            packets: HashMap::new(),
            expected: 0,
            pending: Vec::new(),
            frame_samples: 480,
            expected_timestamp: 0,
            started: false,
            seeded: false,
            decoder: opus::Decoder::new(24000, opus::Channels::Mono)?,
        })
    }
    fn reset(&mut self, epoch: u64) {
        if self.epoch == epoch {
            return;
        }
        self.epoch = epoch;
        self.packets.clear();
        self.pending.clear();
        self.expected = 0;
        self.frame_samples = 480;
        self.expected_timestamp = 0;
        self.started = false;
        self.seeded = false;
    }
    fn add(&mut self, packet: Packet) -> bool {
        if !self.seeded {
            self.expected = packet.header.sequence_number;
            self.seeded = true;
        }
        if packet.header.sequence_number.wrapping_sub(self.expected) > i16::MAX as u16 {
            return false;
        }
        self.packets.insert(packet.header.sequence_number, packet);
        if !self.started && self.packets.len() < 3 {
            return false;
        }
        self.started = true;
        true
    }
    async fn drain(&mut self, session: &Session, force: bool) {
        while !self.packets.is_empty() {
            if self.epoch != session.audio_epoch() {
                self.reset(session.audio_epoch());
                return;
            }
            if let Some(packet) = self.packets.remove(&self.expected) {
                let samples = self
                    .decode(session, &packet.payload, false, self.frame_samples)
                    .await;
                if samples > 0 {
                    self.frame_samples = samples;
                }
                self.expected_timestamp = packet
                    .header
                    .timestamp
                    .wrapping_add(u32::try_from(self.frame_samples * 2).unwrap_or(960));
                self.expected = self.expected.wrapping_add(1);
                continue;
            }
            if !force && self.packets.len() < 3 {
                return;
            }
            let Some((&nearest, packet)) = self
                .packets
                .iter()
                .min_by_key(|(sequence, _)| sequence.wrapping_sub(self.expected))
            else {
                return;
            };
            let distance = nearest.wrapping_sub(self.expected);
            if distance > 10 {
                self.expected = nearest;
                continue;
            }
            let samples = self.missing_samples(distance, packet);
            let payload = self
                .packets
                .get(&self.expected.wrapping_add(1))
                .map(|packet| packet.payload.to_vec());
            self.decode(
                session,
                payload.as_deref().unwrap_or_default(),
                payload.is_some(),
                samples,
            )
            .await;
            self.expected_timestamp = self
                .expected_timestamp
                .wrapping_add(u32::try_from(samples * 2).unwrap_or(960));
            self.expected = self.expected.wrapping_add(1);
        }
    }
    fn missing_samples(&self, distance: u16, packet: &Packet) -> usize {
        let difference = i32::from_ne_bytes(
            packet
                .header
                .timestamp
                .wrapping_sub(self.expected_timestamp)
                .to_ne_bytes(),
        );
        if difference <= 0 || distance == 0 {
            return self.frame_samples;
        }
        let inferred =
            usize::try_from(difference).unwrap_or_default() / (2 * usize::from(distance));
        if (60..=2880).contains(&inferred) && inferred.is_multiple_of(60) {
            inferred
        } else {
            self.frame_samples
        }
    }
    async fn decode(
        &mut self,
        session: &Session,
        payload: &[u8],
        fec: bool,
        samples: usize,
    ) -> usize {
        if session.audio_epoch() != self.epoch {
            self.pending.clear();
            return 0;
        }
        let mut pcm = [0_i16; 2880];
        let limit = if payload.is_empty() || fec {
            samples.min(pcm.len())
        } else {
            pcm.len()
        };
        let Ok(count) = self
            .decoder
            .decode(payload, &mut pcm[..limit], fec && !payload.is_empty())
        else {
            return 0;
        };
        if session.audio_epoch() != self.epoch {
            self.pending.clear();
            return 0;
        }
        for sample in &pcm[..count] {
            self.pending.extend_from_slice(&sample.to_le_bytes());
        }
        while self.pending.len() >= 960 {
            let frame = self.pending.drain(..960).collect();
            session.emit_audio(frame, self.epoch).await;
        }
        count
    }
    async fn flush(&mut self, session: &Session) {
        if !self.pending.is_empty() {
            let mut frame = vec![0; 960];
            let length = self.pending.len().min(960);
            frame[..length].copy_from_slice(&self.pending[..length]);
            self.pending.clear();
            session.emit_audio(frame, self.epoch).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packet_window_rejects_late_packets_and_handles_wrap() {
        let mut buffer = PacketBuffer::new(0).unwrap();
        let mut packet = Packet::default();
        packet.header.sequence_number = u16::MAX;
        assert!(!buffer.add(packet.clone()));
        packet.header.sequence_number = 1;
        assert!(!buffer.add(packet.clone()));
        packet.header.sequence_number = 0;
        assert!(buffer.add(packet.clone()));
        buffer.expected = 1;
        packet.header.sequence_number = 0;
        assert!(!buffer.add(packet));
        buffer.reset(1);
        assert_eq!(buffer.pending, Vec::<u8>::new());
        assert!(!buffer.seeded);
    }
    #[test]
    fn codec_roundtrip_has_exact_twenty_millisecond_frames() {
        let samples = (0..480)
            .map(|index| i16::try_from((index % 80) * 100).unwrap())
            .collect::<Vec<_>>();
        let mut encoder =
            opus::Encoder::new(24000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        encoder.set_inband_fec(true).unwrap();
        let packet = encoder.encode_vec(&samples, 4000).unwrap();
        let mut decoder = opus::Decoder::new(24000, opus::Channels::Mono).unwrap();
        let mut pcm = [0; 2880];
        assert_eq!(decoder.decode(&packet, &mut pcm, false).unwrap(), 480);
        assert_eq!(decoder.decode(&[], &mut pcm[..480], false).unwrap(), 480);
    }
}
