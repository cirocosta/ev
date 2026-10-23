//! Lazy full-duplex device with bounded playback and generation-tagged capture.
use super::{FRAME_BYTES, parse_wav, wav_header};
use crate::Error;
use std::{
    collections::VecDeque,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};
use tokio::sync::mpsc;
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub input: Option<PathBuf>,
    pub output: Option<PathBuf>,
    pub discard_output: bool,
}
pub struct Captured {
    pub pcm: Vec<u8>,
    pub generation: u64,
}
enum Command {
    Play(Vec<u8>, u64),
    Interrupt,
    Mute(bool, u64),
}
struct Shared {
    closed: AtomicBool,
    muted: AtomicBool,
    generation: AtomicU64,
    playback_epoch: AtomicU64,
    queue: Mutex<VecDeque<Command>>,
    changed: Condvar,
    error: Mutex<Option<String>>,
}
impl Shared {
    fn fail(&self, error: impl Into<String>) {
        let mut owner = self.error.lock().expect("audio failure mutex");
        if owner.is_none() {
            *owner = Some(error.into());
        }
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
        let shared = Arc::new(Shared {
            closed: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            playback_epoch: AtomicU64::new(0),
            queue: Mutex::new(VecDeque::new()),
            changed: Condvar::new(),
            error: Mutex::new(None),
        });
        let (capture_tx, capture) = mpsc::channel(8);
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
        if let Some(input) = config.input.clone() {
            return device.open_file(input, config, capture_tx);
        }
        #[cfg(not(target_os = "macos"))]
        {
            drop(capture_tx);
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
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let mut input = process.stdin.take().ok_or("voice input pipe unavailable")?;
            let mut output = process
                .stdout
                .take()
                .ok_or("voice capture pipe unavailable")?;
            let owner = shared.clone();
            device.workers.push(thread::spawn(move||{loop{let mut bytes=[0;FRAME_BYTES+8];if output.read_exact(&mut bytes).is_err(){if !owner.closed.load(Ordering::Acquire){owner.fail("voice microphone failed; check permission in System Settings and try again");}return;}let generation=u64::from_le_bytes(bytes[..8].try_into().expect("generation width"));if generation==owner.generation.load(Ordering::Acquire)&&!owner.muted.load(Ordering::Acquire){let _=capture_tx.try_send(Captured{pcm:bytes[8..].to_vec(),generation});}}}));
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
            Ok(device)
        }
    }
    fn open_file(
        mut self,
        input: PathBuf,
        config: Config,
        capture_tx: mpsc::Sender<Captured>,
    ) -> Result<Self, Error> {
        let shared = self.shared.clone();
        let file = std::fs::File::open(input)?;
        let mut bytes = Vec::new();
        file.take((super::MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        let pcm = parse_wav(&bytes)?;
        let owner = shared.clone();
        self.workers.push(thread::spawn(move || {
            let mut offset = 0;
            while !owner.closed.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(20));
                let mut frame = vec![0; FRAME_BYTES];
                let end = (offset + FRAME_BYTES).min(pcm.len());
                if offset < pcm.len() {
                    frame[..end - offset].copy_from_slice(&pcm[offset..end]);
                }
                offset = end;
                if owner.muted.load(Ordering::Acquire) {
                    continue;
                }
                let generation = owner.generation.load(Ordering::Acquire);
                let _ = capture_tx.try_send(Captured {
                    pcm: frame,
                    generation,
                });
            }
        }));
        let output = if config.discard_output {
            None
        } else {
            config.output
        };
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
        self.shared.closed.store(true, Ordering::Release);
        self.shared.changed.notify_all();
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
        for worker in self.workers.drain(..) {
            worker.join().map_err(|_| "voice audio worker failed")?;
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
fn file_output(shared: &Shared, path: Option<PathBuf>) -> Result<(), Error> {
    let mut file = if let Some(path) = path {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        file.write_all(&wav_header(0))?;
        Some(file)
    } else {
        None
    };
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
