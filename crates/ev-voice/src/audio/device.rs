//! Lazy full-duplex device with bounded playback and generation-tagged capture.
use super::{FRAME_BYTES, parse_wav, wav_header};
use crate::Error;
use std::{
    collections::VecDeque,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Ask for microphone access in the viewer process before creating the room.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub async fn request_microphone() -> Result<(), Error> {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};

    let denied = "allow ev in System Settings > Privacy & Security > Microphone";
    // SAFETY: AVFoundation provides this immutable framework constant.
    let audio = unsafe { AVMediaTypeAudio }.ok_or("audio capture is unavailable")?;
    // SAFETY: audio is a supported media type.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => return Ok(()),
        AVAuthorizationStatus::NotDetermined => {}
        _ => return Err(denied.into()),
    }
    let (send, answer) = tokio::sync::oneshot::channel();
    {
        let send = Mutex::new(Some(send));
        let callback = block2::RcBlock::new(move |granted: objc2::runtime::Bool| {
            if let Some(send) = send.lock().expect("microphone permission").take() {
                let _ = send.send(granted.as_bool());
            }
        });
        // SAFETY: AVFoundation copies the block, then calls it once.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &callback) };
    }
    if answer.await? {
        Ok(())
    } else {
        Err(denied.into())
    }
}

#[cfg(not(target_os = "macos"))]
pub fn request_microphone() -> impl Future<Output = Result<(), Error>> {
    std::future::ready(Err("Live Voice needs a macOS microphone".into()))
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub input: Option<PathBuf>,
    pub output: Option<PathBuf>,
    pub discard_output: bool,
}
/// One 20 ms device frame. Check its age immediately before network submission.
pub struct Captured {
    pub generation: u64,
    pub pcm: Vec<u8>,
    /// When the newest samples of this frame reached the microphone.
    pub captured_at: Instant,
}

impl Captured {
    /// Drop accumulated room speech after the transport or task stalls.
    pub fn is_fresh(&self, now: Instant) -> bool {
        // a macOS tap can batch 100 ms of audio. allow another 60 ms for
        // device latency, conversion and scheduling, including any IPC delay.
        now.saturating_duration_since(self.captured_at) < Duration::from_millis(160)
    }
}
enum Command {
    Play(Vec<u8>, u64),
    Interrupt,
    Mute(bool, u64),
}
struct Shared {
    closed: AtomicBool,
    ready: AtomicBool,
    muted: AtomicBool,
    generation: AtomicU64,
    playback_epoch: AtomicU64,
    queue: Mutex<VecDeque<Command>>,
    changed: Condvar,
    error: Mutex<Option<String>>,
}
impl Shared {
    #[cfg(any(target_os = "macos", test))]
    fn wait_ready(&self, cancel: &CancellationToken, timeout: Duration) -> Result<(), Error> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if cancel.is_cancelled() {
                return Err("voice audio startup cancelled".into());
            }
            if let Some(error) = self.error.lock().expect("audio failure mutex").clone() {
                return Err(error.into());
            }
            if self.ready.load(Ordering::Acquire) {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                return Err("voice audio devices did not start; check permission in System Settings and try again".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn fail(&self, error: impl Into<String>) {
        {
            let mut owner = self.error.lock().expect("audio failure mutex");
            if owner.is_none() {
                *owner = Some(error.into());
            }
        }
        self.close();
    }

    fn close(&self) {
        // the playback worker checks `closed` and then waits, both under the
        // queue mutex. a store and wake that land between the two are never
        // heard, and the join in `Device::close` then never returns. close
        // also runs from drop, so it passes a poisoned queue, not panics.
        let _queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        self.closed.store(true, Ordering::Release);
        self.changed.notify_all();
    }
}
pub struct Device {
    shared: Arc<Shared>,
    capture: Option<mpsc::Receiver<Captured>>,
    workers: Vec<thread::JoinHandle<()>>,
    #[cfg(target_os = "macos")]
    process: Option<std::process::Child>,
    #[cfg(target_os = "macos")]
    directory: Option<tempfile::TempDir>,
}
impl Device {
    pub fn open(config: Config) -> Result<Self, Error> {
        Self::open_cancellable(config, &CancellationToken::new())
    }
    pub fn open_cancellable(config: Config, cancel: &CancellationToken) -> Result<Self, Error> {
        Self::open_device(config, cancel, false)
    }

    /// Open a duplex room with capture gated in both the device and its reader.
    /// The caller unmutes only after the room and its capture epoch are ready.
    pub fn open_room(config: Config, cancel: &CancellationToken) -> Result<Self, Error> {
        Self::open_device(config, cancel, true)
    }

    fn open_device(config: Config, cancel: &CancellationToken, room: bool) -> Result<Self, Error> {
        if cancel.is_cancelled() {
            return Err("voice audio startup cancelled".into());
        }
        let shared = Arc::new(Shared {
            closed: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            muted: AtomicBool::new(room),
            generation: AtomicU64::new(0),
            playback_epoch: AtomicU64::new(0),
            queue: Mutex::new(VecDeque::new()),
            changed: Condvar::new(),
            error: Mutex::new(None),
        });
        // a room can have a five-packet batch in flight and three more
        // arrive during a 250 ms socket write. keep the newest available
        // for recovery. the sender still checks age before submission.
        let (capture_tx, capture) = mpsc::channel(if room { 20 } else { 8 });
        #[allow(unused_mut)] // the macOS branch attaches native worker handles.
        let mut device = Self {
            shared: shared.clone(),
            capture: Some(capture),
            workers: Vec::new(),
            #[cfg(target_os = "macos")]
            process: None,
            #[cfg(target_os = "macos")]
            directory: None,
        };
        if config.input.is_some() || config.output.is_some() || config.discard_output {
            return device.open_file(config, capture_tx);
        }
        #[cfg(not(target_os = "macos"))]
        {
            drop(capture_tx);
            let _ = cancel;
            Err("voice audio devices are supported only on macOS; use a WAV input and --voice-output=none on this machine".into())
        }
        #[cfg(target_os = "macos")]
        {
            use std::{
                os::unix::process::CommandExt,
                process::{Command as ProcessCommand, Stdio},
            };
            let directory = crate::private_tempdir()?;
            let script = directory.path().join("duplex.swift");
            std::fs::write(&script, include_str!("../../assets/duplex.swift"))?;
            let mut process = ProcessCommand::new("/usr/bin/swift")
                .arg(script)
                .args(room.then_some("--room"))
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let mut input = process.stdin.take().ok_or("voice input pipe unavailable")?;
            let output = process
                .stdout
                .take()
                .ok_or("voice capture pipe unavailable")?;
            let owner = shared.clone();
            device.workers.push(thread::spawn(move || {
                read_capture(output, &owner, &capture_tx, room);
            }));
            let owner = shared.clone();
            device.workers.push(thread::spawn(move || {
                loop {
                    let Some(command) = next(&owner) else {
                        return;
                    };
                    let message = match command {
                        Command::Play(pcm, epoch) => {
                            if epoch != owner.playback_epoch.load(Ordering::Acquire) {
                                continue;
                            }
                            if config.discard_output {
                                continue;
                            }
                            packet(1, &pcm)
                        }
                        Command::Interrupt => packet(2, &[]),
                        Command::Mute(muted, generation) => {
                            let mut bytes = generation.to_le_bytes().to_vec();
                            bytes.push(u8::from(muted));
                            packet(3, &bytes)
                        }
                    };
                    if input
                        .write_all(&message)
                        .and_then(|()| input.flush())
                        .is_err()
                    {
                        if !owner.closed.load(Ordering::Acquire) {
                            owner.fail("voice playback pipe failed");
                        }
                        return;
                    }
                }
            }));
            device.process = Some(process);
            device.directory = Some(directory);
            device.shared.wait_ready(cancel, Duration::from_secs(10))?;
            Ok(device)
        }
    }
    fn open_file(
        mut self,
        config: Config,
        capture_tx: mpsc::Sender<Captured>,
    ) -> Result<Self, Error> {
        let shared = self.shared.clone();
        let pcm = if let Some(input) = &config.input {
            let file = std::fs::File::open(input)?;
            let mut bytes = Vec::new();
            file.take((super::MAX_INPUT_BYTES + 1) as u64)
                .read_to_end(&mut bytes)?;
            parse_wav(&bytes)?
        } else {
            Vec::new()
        };
        let output = open_output(if config.discard_output {
            None
        } else {
            config.output
        })?;
        shared.ready.store(true, Ordering::Release);
        let owner = shared.clone();
        self.workers.push(thread::spawn(move || {
            let mut offset = 0;
            while !owner.closed.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(20));
                let captured_at = Instant::now();
                let generation = owner.generation.load(Ordering::Acquire);
                let mut frame = vec![0; FRAME_BYTES];
                let end = (offset + FRAME_BYTES).min(pcm.len());
                if offset < pcm.len() {
                    frame[..end - offset].copy_from_slice(&pcm[offset..end]);
                }
                offset = end;
                if owner.muted.load(Ordering::Acquire) {
                    continue;
                }
                let _ = capture_tx.try_send(Captured {
                    pcm: frame,
                    generation,
                    captured_at,
                });
            }
        }));

        self.workers.push(thread::spawn(move || {
            if let Err(error) = file_output(&shared, output) {
                shared.fail(format!("voice output failed: {error}"));
            }
        }));
        Ok(self)
    }
    pub fn take_capture(&mut self) -> Result<mpsc::Receiver<Captured>, Error> {
        self.capture
            .take()
            .ok_or_else(|| "voice capture receiver already taken".into())
    }
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }
    pub fn play(&self, pcm: Vec<u8>) -> Result<(), Error> {
        if pcm.len() != FRAME_BYTES {
            return Err("invalid PCM16 frame length".into());
        }
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(self
                .error()
                .unwrap_or_else(|| "audio device is closed".into())
                .into());
        }
        let mut queue = self.shared.queue.lock().expect("audio queue mutex");
        let epoch = self.shared.playback_epoch.load(Ordering::Acquire);
        if queue
            .iter()
            .filter(|entry| matches!(entry, Command::Play(..)))
            .count()
            >= 12
            && let Some(index) = queue
                .iter()
                .position(|entry| matches!(entry, Command::Play(..)))
        {
            queue.remove(index);
        }
        queue.push_back(Command::Play(pcm, epoch));
        self.shared.changed.notify_one();
        Ok(())
    }
    pub fn interrupt(&self) {
        let mut queue = self.shared.queue.lock().expect("audio queue mutex");
        self.shared.playback_epoch.fetch_add(1, Ordering::AcqRel);
        queue.retain(|entry| !matches!(entry, Command::Play(..)));
        queue.retain(|entry| !matches!(entry, Command::Interrupt));
        queue.push_front(Command::Interrupt);
        self.shared.changed.notify_one();
    }
    pub fn set_muted(&self, muted: bool) {
        let mut queue = self.shared.queue.lock().expect("audio queue mutex");
        if self.shared.muted.swap(muted, Ordering::AcqRel) == muted {
            return;
        }
        let generation = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
        queue.retain(|entry| !matches!(entry, Command::Mute(..)));
        queue.push_back(Command::Mute(muted, generation));
        self.shared.changed.notify_one();
    }
    pub fn error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .expect("audio failure mutex")
            .clone()
    }
    pub fn close(&mut self) -> Result<(), Error> {
        self.shared.close();
        #[cfg(target_os = "macos")]
        if let Some(mut process) = self.process.take() {
            if let Ok(pid) = i32::try_from(process.id()) {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
            let _ = process.kill();
            let _ = process.wait();
        }
        // join every worker, even after one panicked, so none outlives stop.
        let mut panicked = false;
        for worker in self.workers.drain(..) {
            panicked |= worker.join().is_err();
        }
        if panicked {
            return Err("voice audio worker failed".into());
        }
        if let Some(error) = self.error() {
            return Err(error.into());
        }
        Ok(())
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
fn next(shared: &Shared) -> Option<Command> {
    let mut queue = shared.queue.lock().expect("audio queue mutex");
    loop {
        if let Some(command) = queue.pop_front() {
            return Some(command);
        }
        if shared.closed.load(Ordering::Acquire) {
            return None;
        }
        queue = shared.changed.wait(queue).expect("audio queue mutex");
    }
}
fn open_output(path: Option<PathBuf>) -> Result<Option<std::fs::File>, Error> {
    let Some(path) = path else {
        return Ok(None);
    };
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(&wav_header(0))?;
    Ok(Some(file))
}
fn file_output(shared: &Shared, mut file: Option<std::fs::File>) -> Result<(), Error> {
    let mut written = 0_u32;
    while let Some(command) = next(shared) {
        match command {
            Command::Play(pcm, epoch) => {
                if epoch != shared.playback_epoch.load(Ordering::Acquire) {
                    continue;
                }
                if let Some(file) = file.as_mut() {
                    let next = written
                        .checked_add(u32::try_from(pcm.len())?)
                        .ok_or("voice output exceeds WAV size limit")?;
                    file.write_all(&pcm)?;
                    written = next;
                }
            }
            Command::Mute(muted, generation) => {
                let _ = (muted, generation);
            }
            Command::Interrupt => {}
        }
    }
    if let Some(mut file) = file {
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&wav_header(written))?;
        file.sync_all()?;
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn read_capture(
    mut output: impl Read,
    owner: &Shared,
    capture_tx: &mpsc::Sender<Captured>,
    room: bool,
) {
    if room {
        let mut ready = [0];
        if output.read_exact(&mut ready).is_err() || ready != [1] {
            owner.fail("Live Voice could not start its microphone and speakers");
            return;
        }
        owner.ready.store(true, Ordering::Release);
    }
    let mut bytes = [0; FRAME_BYTES + 16];
    while output.read_exact(&mut bytes).is_ok() {
        owner.ready.store(true, Ordering::Release);
        let generation = u64::from_le_bytes(bytes[..8].try_into().expect("generation width"));
        if generation == owner.generation.load(Ordering::Acquire)
            && !owner.muted.load(Ordering::Acquire)
        {
            let stamp = u64::from_le_bytes(bytes[8..16].try_into().expect("timestamp width"));
            let now = Instant::now();
            let captured_at = if room {
                let Ok(uptime) = nix::time::ClockId::from_raw(nix::libc::CLOCK_UPTIME_RAW).now()
                else {
                    owner.fail("voice capture clock is unavailable");
                    return;
                };
                let Some(captured_at) = capture_instant(now, uptime.into(), stamp) else {
                    continue;
                };
                captured_at
            } else {
                now
            };
            let _ = capture_tx.try_send(Captured {
                pcm: bytes[16..].to_vec(),
                generation,
                captured_at,
            });
        }
    }
    if !owner.closed.load(Ordering::Acquire) {
        owner.fail("voice lost its microphone or speakers; check devices and microphone permission in System Settings");
    }
}
// Darwin's CLOCK_UPTIME_RAW and AVAudioTime host time measure the same uptime.
// Keep the hardware sample time through conversion, helper IPC, and the Rust queue.
#[cfg(any(target_os = "macos", test))]
fn capture_instant(now: Instant, uptime: Duration, stamp: u64) -> Option<Instant> {
    let age = uptime.checked_sub(Duration::from_nanos(stamp))?;
    now.checked_sub(age)
}

#[cfg(target_os = "macos")]
fn packet(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind];
    bytes.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or_default()
            .to_le_bytes(),
    );
    bytes.extend_from_slice(payload);
    bytes
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn room_converter_preserves_multichannel_microphone_signal() {
        let status = std::process::Command::new("/usr/bin/swift")
            .args(["-D", "EV_TEST_CAPTURE", "assets/duplex.swift"])
            .status()
            .unwrap();
        assert!(
            status.success(),
            "room microphone conversion failed: {status}"
        );
    }

    #[test]
    fn helper_backlog_counts_against_capture_age() {
        let now = Instant::now();
        let uptime = Duration::from_secs(5);
        let stamp = 4_860_000_000;
        let frame = Captured {
            pcm: Vec::new(),
            generation: 0,
            captured_at: capture_instant(now, uptime, stamp).unwrap(),
        };
        assert!(frame.is_fresh(now + Duration::from_millis(19)));
        assert!(!frame.is_fresh(now + Duration::from_millis(20)));
        assert!(capture_instant(now, uptime, 5_100_000_000).is_none());
    }

    #[test]
    fn wav_device_owns_capture_and_finalizes_output() {
        let directory = crate::private_tempdir().unwrap();
        let input = directory.path().join("in.wav");
        let output = directory.path().join("out.wav");
        let mut bytes = wav_header(960).to_vec();
        bytes.extend_from_slice(&vec![0; 960]);
        std::fs::write(&input, bytes).unwrap();
        let mut device = Device::open(Config {
            input: Some(input),
            output: Some(output.clone()),
            discard_output: false,
        })
        .unwrap();
        device.play(vec![1; 960]).unwrap();
        device.close().unwrap();
        assert_eq!(
            parse_wav(&std::fs::read(output).unwrap()).unwrap(),
            vec![1; 960]
        );
    }
    #[test]
    fn mute_advances_generation_and_invalid_audio_is_rejected() {
        let shared = Arc::new(Shared {
            closed: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            playback_epoch: AtomicU64::new(0),
            queue: Mutex::new(VecDeque::new()),
            changed: Condvar::new(),
            error: Mutex::new(None),
        });
        let mut device = Device {
            shared,
            capture: None,
            workers: Vec::new(),
            #[cfg(target_os = "macos")]
            process: None,
            #[cfg(target_os = "macos")]
            directory: None,
        };
        assert!(device.play(vec![0; 2]).is_err());
        device.set_muted(true);
        assert_eq!(device.generation(), 1);
        device.set_muted(true);
        assert_eq!(device.generation(), 1);
        device.set_muted(false);
        assert_eq!(device.generation(), 2);
        device.close().unwrap();
    }
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    #[test]
    fn output_only_test_mode_never_opens_a_microphone_and_records_playback() {
        let directory = crate::private_tempdir().unwrap();
        let output = directory.path().join("out.wav");
        let mut device = Device::open(Config {
            output: Some(output.clone()),
            ..Config::default()
        })
        .unwrap();
        let mut capture = device.take_capture().unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(1);
        let frame = loop {
            if let Ok(frame) = capture.try_recv() {
                break frame;
            }
            assert!(std::time::Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(frame.pcm, vec![0; FRAME_BYTES]);
        device.play(vec![1; FRAME_BYTES]).unwrap();
        device.close().unwrap();
        assert_eq!(
            parse_wav(&std::fs::read(output).unwrap()).unwrap(),
            vec![1; FRAME_BYTES]
        );
    }
    #[tokio::test]
    async fn room_capture_opens_only_in_the_unmuted_generation() {
        let config = Config {
            discard_output: true,
            ..Config::default()
        };
        let mut device = Device::open_room(config, &CancellationToken::new()).unwrap();
        let mut captured = device.take_capture().unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(80), captured.recv())
                .await
                .is_err()
        );
        device.set_muted(false);
        let frame = tokio::time::timeout(Duration::from_secs(1), captured.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.generation, 1);
        device.set_muted(true);
        assert_ne!(frame.generation, device.generation());
        device.close().unwrap();
    }
    #[test]
    fn readiness_never_hides_failure_cancellation_or_startup_timeout() {
        let mut device = Device::open(Config {
            discard_output: true,
            ..Config::default()
        })
        .unwrap();
        device
            .shared
            .wait_ready(&CancellationToken::new(), Duration::from_secs(1))
            .unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(
            device
                .shared
                .wait_ready(&cancel, Duration::from_secs(1))
                .is_err()
        );
        device.shared.ready.store(false, Ordering::Release);
        assert!(
            device
                .shared
                .wait_ready(&CancellationToken::new(), Duration::ZERO)
                .unwrap_err()
                .to_string()
                .contains("did not start")
        );
        device.shared.fail("fixture native startup failed");
        assert_eq!(
            device
                .shared
                .wait_ready(&CancellationToken::new(), Duration::from_secs(1))
                .unwrap_err()
                .to_string(),
            "fixture native startup failed"
        );
        assert!(device.close().is_err());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn close_reaps_a_stalled_helper_before_joining_its_pipe_workers() {
        use std::os::unix::process::CommandExt as _;
        use std::process::{Command as ProcessCommand, Stdio};

        let mut device = Device::open_room(
            Config {
                discard_output: true,
                ..Config::default()
            },
            &CancellationToken::new(),
        )
        .unwrap();
        // Keep both pipes open without reading or writing PCM.
        let mut helper = ProcessCommand::new("/bin/sleep")
            .arg("10")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = helper.stdout.take().unwrap();
        let mut input = helper.stdin.take().unwrap();
        device.process = Some(helper);
        let started = Arc::new(std::sync::Barrier::new(3));
        let read = started.clone();
        device.workers.push(thread::spawn(move || {
            read.wait();
            assert!(output.read_exact(&mut [0]).is_err());
        }));
        let write = started.clone();
        device.workers.push(thread::spawn(move || {
            write.wait();
            while input.write_all(&[0; FRAME_BYTES]).is_ok() {}
        }));
        started.wait();
        let before = Instant::now();
        device.close().unwrap();
        assert!(before.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn closing_holds_the_queue_so_the_playback_worker_cannot_miss_it() {
        let mut device = Device::open(Config {
            discard_output: true,
            ..Config::default()
        })
        .unwrap();
        let shared = device.shared.clone();
        // stand where the worker stands between its check and its wait.
        let queue = shared.queue.lock().unwrap();
        assert!(!shared.closed.load(Ordering::Acquire));
        thread::scope(|scope| {
            scope.spawn(|| shared.fail("fixture native startup failed"));
            // the failure is recorded before the close; wait for that state.
            while shared.error.lock().unwrap().is_none() {
                thread::yield_now();
            }
            assert!(
                !shared.closed.load(Ordering::Acquire),
                "closed without the queue mutex: the worker's wake can be lost"
            );
            drop(queue);
        });
        assert!(shared.closed.load(Ordering::Acquire));
        assert!(device.close().is_err());
    }
    #[test]
    fn invalid_output_is_refused_during_open() {
        let directory = crate::private_tempdir().unwrap();
        assert!(
            Device::open(Config {
                output: Some(directory.path().join("missing/out.wav")),
                ..Config::default()
            })
            .is_err()
        );
    }
}
