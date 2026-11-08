//! Fixed, latest-only publication from the native audio IO callback.
use super::Waveform;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};

pub(super) struct FastEnvelope {
    active: AtomicBool,
    producer: AtomicBool,
    sequence: AtomicU64,
    peaks: [AtomicU32; 32],
    phase: AtomicU64,
    partial: AtomicU32,
}
impl FastEnvelope {
    pub(super) fn new() -> Self {
        Self {
            active: AtomicBool::new(true),
            producer: AtomicBool::new(false),
            sequence: AtomicU64::new(0),
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            phase: AtomicU64::new(0),
            partial: AtomicU32::new(0),
        }
    }

    pub(super) fn deactivate(&self) {
        self.active.store(false, SeqCst);
    }

    // only the native callback supplies samples; the closure cannot escape.
    pub(super) fn push(&self, frames: usize, rate: f64, mut peak: impl FnMut(usize) -> f32) {
        if frames == 0
            || frames > 8192
            || !self.active.load(SeqCst)
            || self
                .producer
                .compare_exchange(false, true, SeqCst, SeqCst)
                .is_err()
        {
            return;
        }
        let mut phase = f64::from_bits(self.phase.load(SeqCst));
        let mut partial = f32::from_bits(self.partial.load(SeqCst));
        let mut peaks = self
            .peaks
            .each_ref()
            .map(|p| f32::from_bits(p.load(SeqCst)));
        let mut completed = false;
        for frame in 0..frames {
            let sample = peak(frame).abs();
            if sample.is_finite() {
                partial = partial.max(sample.min(1.0));
            }
            // retain fractional samples, e.g. alternating 221/220 at 44.1 kHz.
            phase += 200.0;
            if phase >= rate {
                phase -= rate;
                peaks.copy_within(1.., 0);
                peaks[31] = partial;
                partial = 0.0;
                completed = true;
            }
        }
        self.phase.store(phase.to_bits(), SeqCst);
        self.partial.store(partial.to_bits(), SeqCst);
        if completed {
            self.sequence.fetch_add(1, SeqCst);
            for (slot, value) in self.peaks.iter().zip(peaks) {
                slot.store(value.to_bits(), SeqCst);
            }
            self.sequence.fetch_add(1, SeqCst);
        }
        self.producer.store(false, SeqCst);
    }

    pub(super) fn snapshot(&self, previous: u64) -> Option<(u64, Waveform)> {
        let sequence = self.sequence.load(SeqCst);
        if sequence == previous || !sequence.is_multiple_of(2) || !self.active.load(SeqCst) {
            return None;
        }
        let peaks = self
            .peaks
            .each_ref()
            .map(|p| f32::from_bits(p.load(SeqCst)));
        // one attempt: a raced read must not acknowledge this generation.
        (sequence == self.sequence.load(SeqCst) && self.active.load(SeqCst))
            .then_some((sequence, peaks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn native_rates_partial_bins_sign_quiet_and_no_duplicates() {
        for rate in [8000_u32, 24000, 44100, 48000, 96000, 384_000] {
            let envelope = FastEnvelope::new();
            // split on a non-bin boundary; 160ms is exactly 32 bins at each rate.
            let frames = usize::try_from(rate * 160 / 1000).unwrap();
            let mut offset = 0;
            while offset < frames {
                let count = (frames - offset).min(137);
                envelope.push(count, f64::from(rate), |_| -2.0);
                offset += count;
            }
            let (sequence, peaks) = envelope.snapshot(0).unwrap();
            assert_eq!(peaks, [1.0; 32], "rate {rate}");
            assert!(envelope.snapshot(sequence).is_none());
            assert_eq!(f64::from_bits(envelope.phase.load(SeqCst)), 0.0);
            let mut remaining = frames;
            while remaining > 0 {
                let count = remaining.min(8192);
                envelope.push(count, f64::from(rate), |_| 0.0);
                remaining -= count;
            }
            assert_eq!(envelope.snapshot(sequence).unwrap().1, [0.0; 32]);
        }
    }

    #[test]
    fn partial_bin_and_rejected_callbacks_do_not_publish() {
        let envelope = FastEnvelope::new();
        envelope.push(0, 44100.0, |_| unreachable!());
        envelope.push(8193, 44100.0, |_| unreachable!());
        envelope.push(220, 44100.0, |_| -0.5);
        assert!(envelope.snapshot(0).is_none());
        envelope.push(1, 44100.0, |_| f32::NAN);
        let (sequence, peaks) = envelope.snapshot(0).unwrap();
        assert_eq!(peaks[31], 0.5);
        envelope.producer.store(true, SeqCst);
        envelope.push(240, 48000.0, |_| unreachable!());
        envelope.producer.store(false, SeqCst);
        envelope.sequence.store(sequence + 1, SeqCst);
        assert!(
            envelope.snapshot(sequence).is_none(),
            "odd generation skipped"
        );
        envelope.sequence.store(sequence, SeqCst);
        assert!(
            envelope.snapshot(0).is_some(),
            "skipped read did not acknowledge"
        );
        envelope.deactivate();
        envelope.push(240, 48000.0, |_| unreachable!());
        assert!(envelope.snapshot(0).is_none());
    }

    #[test]
    fn concurrent_snapshots_are_coherent() {
        let envelope = Arc::new(FastEnvelope::new());
        let producer = envelope.clone();
        let handle = std::thread::spawn(move || {
            for i in 0..2000 {
                producer.push(7680, 48000.0, |_| if i % 2 == 0 { 0.25 } else { 0.75 });
            }
        });
        let mut sequence = 0;
        while !handle.is_finished() {
            if let Some((next, peaks)) = envelope.snapshot(sequence) {
                assert!(peaks.iter().all(|p| p.to_bits() == peaks[0].to_bits()));
                sequence = next;
            }
        }
        handle.join().unwrap();
    }
}
