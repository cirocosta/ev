//! Duplex PCM and serialized control for an admitted room.
use super::{
    Arc, Attempt, AudioWorker, Call, Control, Device, Duration, Failure, Media, MicrophoneLease,
    Packet, Phase, Snapshot, Status, device, lost, mpsc, problem, terminal,
};

use ev_live::hub::{CaptionBinding, VoiceCaptions};

type Captions<'a, 'b> = (
    Option<&'a VoiceCaptions>,
    &'b mut Option<CaptionBinding<'a>>,
);

pub(super) async fn conversation(
    c: &Call,
    a: &Attempt,
    first: &Snapshot,
    media: &mut Media,
    audio: (MicrophoneLease, device::Config),
    controls: mpsc::Receiver<(Control, u64)>,
    captions: Captions<'_, '_>,
) -> Result<(), Failure> {
    // The opening worker owns its reservation even if cancelled during setup.
    let cancel = c.stop.child_token();
    let _cancel = cancel.clone().drop_guard();
    let (opened, mut opening) = tokio::sync::oneshot::channel();
    let (hold, closed) = std::sync::mpsc::channel::<()>();
    let task = tokio::task::spawn_blocking(move || {
        let (_lease, config) = audio;
        let result = Device::open_room(config, &cancel).and_then(|mut device| {
            let frames = device.take_capture()?;
            Ok((Arc::new(device), frames))
        });
        match result {
            Ok((device, frames)) => {
                if opened.send(Ok((device.clone(), frames))).is_ok() {
                    let _ = closed.recv();
                }
            }
            Err(e) => {
                let _ = opened.send(Err(e));
            }
        }
    });
    *c.audio_worker.lock() = Some(AudioWorker { hold, task });
    let (device, mut frames) = loop {
        tokio::select! {
            ready = &mut opening => break ready.map_err(problem)?.map_err(problem)?,
            packet = media.receive() => {
                if packet.map_err(lost)?.is_none() {
                    return Ok(());
                }
            }
        }
    };
    c.gates.lock().device = Some(device.clone());
    tokio::select! {
        result = monitor(c, a, first, controls, captions) => result,
        result = duplex(c, &device, media, &mut frames) => result,
    }
}
async fn monitor(
    c: &Call,
    a: &Attempt,
    first: &Snapshot,
    mut controls: mpsc::Receiver<(Control, u64)>,
    (feed, binding): Captions<'_, '_>,
) -> Result<(), Failure> {
    let mut current = first.clone();
    let mut receipt = None;
    let mut prior_lines = Vec::new();
    let mut start_muted = c.state.lock().muted;
    if start_muted {
        c.gates.lock().mute.pending = true;
    }
    loop {
        if current.transcripts != prior_lines {
            if let Some(binding) = &*binding {
                binding.publish(current.room(), current.generation(), &current.transcripts);
            }
            prior_lines.clone_from(&current.transcripts);
        }
        if start_muted
            && matches!(
                current.state,
                Status::Ready | Status::Listening | Status::Muted | Status::Speaking
            )
        {
            current = a.control(&current, Control::Mute).await.map_err(lost)?;
            receipt = Some((Control::Mute, 0));
            start_muted = false;
        }
        if let Some(result) = adopt(c, &current, receipt.take()) {
            return result;
        }
        let poll = async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let recovery = feed.and_then(|feed| {
                let epoch = feed.ready_epoch()?;
                if binding.as_ref().is_some_and(|old| old.epoch == epoch) {
                    return None;
                }
                feed.binding(epoch)
            });
            if let Some(recovery) = recovery {
                let next = a.fresh_status(&current).await?;
                Ok((Some(next), Some(recovery)))
            } else {
                a.status(&current).await.map(|next| (next, None))
            }
        };
        let command = tokio::select! {
            command = controls.recv() => command,
            result = poll => {
                let (next, recovery) = result.map_err(lost)?;
                if let Some(next) = next {
                    if let Some(recovery) = recovery {
                        recovery.publish(next.room(), next.generation(), &next.transcripts);
                        prior_lines.clone_from(&next.transcripts);
                        *binding = Some(recovery);
                    }
                    current = next;
                }
                continue;
            }
        };
        let Some((action, ticket)) = command else {
            return Ok(());
        };
        current = a
            .control(&current, action)
            .await
            .map_err(|e| lost(format!("Voice control was not confirmed: {e}")))?;
        receipt = Some((action, ticket));
    }
}
async fn duplex(
    c: &Call,
    device: &Device,
    media: &mut Media,
    frames: &mut mpsc::Receiver<device::Captured>,
) -> Result<(), Failure> {
    // tolerate a short write delay without discarding a fresh 100 ms batch.
    const WRITE_STALL: Duration = Duration::from_millis(120);
    let (mut reader, mut writer) = media.split();
    let send = async {
        let mut seq = 0;
        let mut next = tokio::time::Instant::now();
        let mut stalled = false;
        // macOS delivers several consecutive packets per callback. pace the
        // bounded device queue in order unless the socket itself fell behind.
        while let Some(mut frame) = frames.recv().await {
            tokio::time::sleep_until(next).await;
            {
                let waiting = std::time::Instant::now();
                let slot = writer.ready().await.map_err(lost)?;
                if stalled || waiting.elapsed() >= WRITE_STALL {
                    while let Ok(latest) = frames.try_recv() {
                        frame = latest;
                    }
                    stalled = false;
                }
                if frames.is_closed() {
                    break;
                }
                let g = c.gates.lock();
                let Some(epoch) = g.capture else { continue };
                if c.stop.is_cancelled()
                    || device.generation() != frame.generation
                    || !frame.is_fresh(std::time::Instant::now())
                {
                    continue;
                }
                seq += 1;
                let pcm = frame.pcm.as_slice().try_into().map_err(problem)?;
                slot.start(&Packet {
                    sequence: seq,
                    epoch,
                    pcm,
                })
                .map_err(lost)?;
                drop(g);
                c.update_level(&c.mic_level, pcm);
            }
            next = (next + Duration::from_millis(20))
                .max(tokio::time::Instant::now() + Duration::from_millis(15));
            let writing = std::time::Instant::now();
            writer.flush().await.map_err(lost)?;
            stalled = writing.elapsed() >= WRITE_STALL && !frames.is_empty();
        }
        Err(lost(
            device
                .error()
                .unwrap_or_else(|| "Voice microphone disconnected.".into()),
        ))
    };
    let play = async {
        while let Some(bytes) = reader.receive().await.map_err(lost)? {
            let p = Packet::decode(&bytes).expect("validated packet");
            let mut g = c.gates.lock();
            if p.epoch < g.epoch || p.sequence <= g.sequence {
                continue;
            }
            if p.epoch > g.epoch {
                device.interrupt();
                g.epoch = p.epoch;
            }
            g.sequence = p.sequence;
            if !g.joined || g.cut || c.stop.is_cancelled() {
                continue;
            }
            device.play(p.pcm.to_vec()).map_err(lost)?;
            drop(g);
            c.update_level(&c.speaker_level, p.pcm);
        }
        Ok(())
    };
    // the server can keep a room alive with silence after the tap stops.
    // even silent microphone frames update the meter's timestamp.
    let watch_capture = async {
        loop {
            let generation = device.generation();
            let since = std::time::Instant::now();
            tokio::time::sleep(Duration::from_secs(2)).await;
            let g = c.gates.lock();
            if g.capture.is_some()
                && device.generation() == generation
                && c.mic_level.lock().is_none_or(|level| level.at < since)
            {
                return Err(lost(
                    "Live Voice can't get microphone audio in time. Check your input device and rejoin.",
                ));
            }
        }
    };
    tokio::select! {
        result = watch_capture => result,
        result = send => result,
        result = play => result,
    }
}
fn adopt(c: &Call, s: &Snapshot, receipt: Option<(Control, u64)>) -> Option<Result<(), Failure>> {
    let phase = match s.state {
        Status::Ended | Status::Ending | Status::Error => return Some(terminal(s)),
        Status::Connecting => Phase::Joining,
        _ if s.muted => Phase::Muted,
        Status::Speaking => Phase::Speaking,
        _ => Phase::Listening,
    };
    let mut g = c.gates.lock();
    if c.stop.is_cancelled() {
        return Some(Ok(()));
    }
    if let Some((action, ticket)) = receipt {
        match action {
            Control::Interrupt => g.cut = false,
            Control::Mute | Control::Unmute if ticket == g.mute.ticket => {
                if s.muted != (action == Control::Mute) {
                    return Some(Err(lost("Microphone control was not confirmed.")));
                }
                g.mute.pending = false;
                g.mute.rejoin_muted = s.muted;
            }
            _ => {}
        }
    }
    let d = g.device.as_ref()?;
    if let Some(e) = d.error() {
        return Some(Err(lost(e)));
    }
    let joined = phase != Phase::Joining;
    let capture = (joined && !s.muted && !g.mute.pending).then_some(s.capture_epoch);
    if capture != g.capture {
        d.set_muted(true);
        if capture.is_some() {
            d.set_muted(false);
        }
    }
    if s.epoch > g.epoch {
        d.interrupt();
    }
    g.capture = capture;
    g.joined = joined;
    g.epoch = g.epoch.max(s.epoch);
    drop(g);
    c.publish(|state| {
        if state.phase != Phase::Ending {
            state.phase = phase;
            state.muted = s.muted;
        }
    });
    None
}

#[cfg(test)]
mod tests;
