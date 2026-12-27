//! Shape the two directions independently while exercising the room's WAV device.
use super::super::{Gates, Voice};
use super::*;
use ev_protocol::voice_room::PCM_BYTES;
use futures_util::{SinkExt as _, StreamExt as _, stream::SplitStream};
use std::{path::Path, time::Instant};
use tokio::io::{DuplexStream, Join, duplex as pipe, join};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        protocol::{Role, WebSocketConfig},
    },
};

fn wav_device(output: &Path) -> Arc<Device> {
    let device = Arc::new(
        Device::open_room(
            device::Config {
                output: Some(output.to_owned()),
                ..Default::default()
            },
            &tokio_util::sync::CancellationToken::new(),
        )
        .unwrap(),
    );
    device.set_muted(false);
    device
}

fn voice(device: &Arc<Device>) -> (Voice, mpsc::Receiver<(Control, u64)>) {
    let (controls, commands) = mpsc::channel(2);
    let call = Arc::new(Call {
        gates: parking_lot::Mutex::new(Gates {
            device: Some(device.clone()),
            joined: true,
            capture: Some(1),
            epoch: 1,
            ..Gates::default()
        }),
        wake: Box::new(|| {}),
        state: parking_lot::Mutex::default(),
        stop: tokio_util::sync::CancellationToken::new(),
        retry: tokio::sync::Notify::new(),
        overflow: tokio_util::sync::CancellationToken::new(),
        controls,
        audio_worker: parking_lot::Mutex::default(),
        mic_level: parking_lot::Mutex::default(),
        speaker_level: parking_lot::Mutex::default(),
    });
    let mut voice = Voice::default();
    voice.call.replace(call);
    (voice, commands)
}

type Peer = WebSocketStream<Join<DuplexStream, DuplexStream>>;

async fn shaped() -> (Media, Peer) {
    let (client_read, server_write) = pipe(32_768);
    // Only the header and first samples fit. Capture needs a peer read to finish.
    let (client_write, server_read) = pipe(32);
    let config = WebSocketConfig::default().write_buffer_size(0);
    let client = WebSocketStream::from_raw_socket(
        join(client_read, client_write),
        Role::Client,
        Some(config),
    )
    .await;
    let peer =
        WebSocketStream::from_raw_socket(join(server_read, server_write), Role::Server, None).await;
    (Media::from(client), peer)
}

// Embed the remote send time in the samples so even batched WAV writes have an age.
fn packet(sequence: u64, start: Instant) -> Message {
    let mut pcm = [0; PCM_BYTES];
    pcm[..8].copy_from_slice(
        &u64::try_from(start.elapsed().as_micros())
            .unwrap()
            .to_le_bytes(),
    );
    Message::Binary(
        Packet {
            sequence,
            epoch: 1,
            pcm: &pcm,
        }
        .encode()
        .into(),
    )
}

fn samples(output: &Path) -> Vec<Duration> {
    let bytes = std::fs::read(output).unwrap();
    bytes[44..]
        .as_chunks::<PCM_BYTES>()
        .0
        .iter()
        .map(|chunk| Duration::from_micros(u64::from_le_bytes(chunk[..8].try_into().unwrap())))
        .collect()
}

async fn observe(start: Instant, output: &Path, count: usize) -> (Duration, Duration) {
    let mut ages = Vec::new();
    let mut played = Vec::new();
    while played.len() < count {
        let now = start.elapsed();
        for stamp in samples(output).into_iter().skip(played.len()) {
            ages.push(now.saturating_sub(stamp));
            played.push(now);
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    (
        ages.into_iter().max().unwrap(),
        played
            .windows(2)
            .map(|w| w[1].checked_sub(w[0]).unwrap())
            .max()
            .unwrap(),
    )
}

async fn wait_for_submission(call: &Call, since: Instant) {
    while call.mic_level.lock().is_none_or(|level| level.at < since) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn assert_capture(message: Message, epoch: u64, marker: u8) {
    let frame = Packet::decode(&message.into_data()).map(|p| (p.epoch, p.pcm[0]));
    assert_eq!(frame, Some((epoch, marker)));
}

async fn resume_uplink(up: &mut SplitStream<Peer>, at: tokio::time::Instant) {
    tokio::time::sleep_until(at).await;
    assert_capture(up.next().await.unwrap().unwrap(), 1, 1);
    let mut got_audio = false;
    let mut got_pong = false;
    while !(got_audio && got_pong) {
        match up.next().await.unwrap().unwrap() {
            Message::Pong(token) => {
                assert_eq!(&token[..], b"duplex");
                got_pong = true;
            }
            message => {
                assert_capture(message, 1, 7);
                got_audio = true;
            }
        }
    }
}

#[tokio::test]
async fn outgoing_stall_preserves_playout_and_cut_in() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("speaker.wav");
    let device = wav_device(&output);
    let (voice, _commands) = voice(&device);
    let call = voice.call.as_ref().unwrap();
    let (mic, mut frames) = mpsc::channel(8);
    let (mut media, peer) = shaped().await;
    let (mut down, mut up) = peer.split();
    let scenario = async {
        let start = Instant::now();
        let origin = tokio::time::Instant::from_std(start);
        let capture = |marker| device::Captured {
            pcm: vec![marker; PCM_BYTES],
            captured_at: Instant::now(),
            generation: device.generation(),
        };
        let feed = async {
            down.send(packet(1, start)).await.unwrap();
            while samples(&output).is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            mic.send(capture(1)).await.unwrap();
            wait_for_submission(call, start).await;
            for i in 1..=10 {
                tokio::time::sleep_until(origin + Duration::from_millis(20 * i)).await;
                down.send(packet(i + 1, start)).await.unwrap();
                if i == 3 {
                    down.send(Message::Ping(b"duplex".as_slice().into()))
                        .await
                        .unwrap();
                }
                if i <= 6 {
                    mic.send(capture(u8::try_from(i + 1).unwrap()))
                        .await
                        .unwrap();
                }
            }
        };
        let ((), (), (age, gap)) = tokio::join!(
            feed,
            resume_uplink(&mut up, origin + Duration::from_millis(160)),
            observe(start, &output, 11)
        );
        // A second partial write overlaps Cut In and mute. Only this frame was committed.
        let second_stall = Instant::now();
        mic.send(capture(8)).await.unwrap();
        wait_for_submission(call, second_stall).await;
        mic.send(capture(9)).await.unwrap();
        let cut = Instant::now();
        voice.control(Control::Interrupt);
        let silenced = cut.elapsed();
        voice.control(Control::Mute);
        for i in 12..=16 {
            down.send(packet(i, start)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_capture(up.next().await.unwrap().unwrap(), 1, 8);
        down.send(Message::Ping(b"barrier".as_slice().into()))
            .await
            .unwrap();
        assert!(matches!(up.next().await, Some(Ok(Message::Pong(_)))));
        assert_eq!(samples(&output).len(), 11, "wrote audio after Cut In");
        eprintln!(
            "160 ms upstream hold / 20 ms downstream PCM: max send-to-WAV age {age:?}, max WAV gap {gap:?}, Cut In returned with output gated in {silenced:?}; 0/5 subsequent frames written"
        );
        assert!(
            age < Duration::from_millis(100),
            "speaker waited for capture: {age:?}"
        );
        assert!(gap < Duration::from_millis(110), "playout stalled: {gap:?}");
        device.set_muted(false);
        call.gates.lock().capture = Some(2);
        for frame in [
            device::Captured {
                generation: 0,
                ..capture(10)
            },
            device::Captured {
                captured_at: Instant::now().checked_sub(Duration::from_secs(1)).unwrap(),
                ..capture(11)
            },
        ] {
            mic.send(frame).await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        mic.send(capture(12)).await.unwrap();
        assert_capture(up.next().await.unwrap().unwrap(), 2, 12);
    };
    tokio::select! {
        result = duplex(call, &device, &mut media, &mut frames) => panic!("media ended early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(4), scenario) => result.unwrap()
    }
}

#[tokio::test]
async fn microphone_callback_keeps_all_five_packets_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let device = wav_device(&dir.path().join("speaker.wav"));
    let (voice, _commands) = voice(&device);
    let call = voice.call.as_ref().unwrap();
    let (mic, mut frames) = mpsc::channel(8);
    let (mut media, mut peer) = shaped().await;
    // a single macOS tap can deliver 100 ms of samples at once.
    let now = Instant::now();
    for marker in 1..=5 {
        mic.try_send(device::Captured {
            pcm: vec![marker; PCM_BYTES],
            generation: device.generation(),
            captured_at: now
                .checked_sub(Duration::from_millis(115 - 20 * u64::from(marker)))
                .unwrap(),
        })
        .unwrap();
    }
    let receive = async {
        // a brief write delay still leaves the whole batch fresh.
        tokio::time::sleep(Duration::from_millis(50)).await;
        for marker in 1..=5 {
            assert_capture(peer.next().await.unwrap().unwrap(), 1, marker);
        }
        assert!(now.elapsed() >= Duration::from_millis(60));
    };
    tokio::select! {
        result = duplex(call, &device, &mut media, &mut frames) => panic!("media ended early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(1), receive) => result.unwrap(),
    }
}

#[tokio::test]
async fn stalled_write_recovers_at_the_latest_microphone_batch() {
    let dir = tempfile::tempdir().unwrap();
    let mut device = wav_device(&dir.path().join("speaker.wav"));
    // use the real device queue size with deterministic, numbered callbacks.
    let capture = Arc::get_mut(&mut device).unwrap().take_capture().unwrap();
    let (mic, mut frames) = mpsc::channel(capture.max_capacity());
    let (voice, _commands) = voice(&device);
    let call = voice.call.as_ref().unwrap();
    let (mut media, mut peer) = shaped().await;
    let scenario = async {
        let start = Instant::now();
        for batch in 0..3 {
            for i in 1..=5 {
                let _ = mic.try_send(device::Captured {
                    pcm: vec![batch * 5 + i; PCM_BYTES],
                    generation: device.generation(),
                    captured_at: Instant::now(),
                });
            }
            if batch == 0 {
                wait_for_submission(call, start).await;
            }
            if batch < 2 {
                tokio::time::sleep(Duration::from_millis(95)).await;
            }
        }
        assert_capture(peer.next().await.unwrap().unwrap(), 1, 1);
        assert_capture(peer.next().await.unwrap().unwrap(), 1, 15);
    };
    tokio::select! {
        result = duplex(call, &device, &mut media, &mut frames) => panic!("media ended early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(1), scenario) => result.unwrap(),
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires an active microphone with sound; audio stays in an in-memory socket"]
async fn native_room_delivers_continuous_microphone_audio() {
    let _lease = MicrophoneLease::for_room().unwrap();
    device::request_microphone().await.unwrap();
    let mut mic = Device::open_room(
        device::Config::default(),
        &tokio_util::sync::CancellationToken::new(),
    )
    .unwrap();
    let mut frames = mic.take_capture().unwrap();
    let device = Arc::new(mic);
    let (voice, _commands) = voice(&device);
    let call = voice.call.as_ref().unwrap();
    let (mut media, mut peer) = shaped().await;
    device.set_muted(false);
    let mut count = 0;
    let mut signal = false;
    let receive = async {
        while let Some(Ok(Message::Binary(bytes))) = peer.next().await {
            let packet = Packet::decode(&bytes).unwrap();
            count += 1;
            signal |= packet.pcm.iter().any(|&byte| byte != 0);
            assert_eq!(packet.sequence, count);
            assert_eq!(packet.epoch, 1);
        }
    };
    tokio::select! {
        result = duplex(call, &device, &mut media, &mut frames) => panic!("media ended early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), receive) => assert!(result.is_err()),
    }
    eprintln!("received {count} microphone packets in 5 seconds");
    assert!(count >= 220);
    assert!(signal, "every microphone sample was zero");
}

#[tokio::test]
async fn missing_microphone_packets_interrupt_an_open_room() {
    let dir = tempfile::tempdir().unwrap();
    let device = wav_device(&dir.path().join("speaker.wav"));
    let (voice, _commands) = voice(&device);
    let call = voice.call.as_ref().unwrap();
    let (_mic, mut frames) = mpsc::channel(8);
    let (mut media, _peer) = shaped().await;
    let result = tokio::time::timeout(
        Duration::from_secs(4),
        duplex(call, &device, &mut media, &mut frames),
    )
    .await
    .expect("room stayed open without microphone packets");
    let (phase, message) = result.unwrap_err();
    assert_eq!(phase, Phase::Interrupted);
    assert!(message.contains("microphone"));
}
