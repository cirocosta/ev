//! Window-local notification cues. The server decides what happened; the
//! viewer decides whether to interrupt, and plays on the user's machine.

use ev_client::Notification;

#[cfg(target_os = "macos")]
mod macos;

/// The order also gives bursts their priority: errors and requests for the
/// user must not wait behind a backlog of completion cues.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Cue {
    Ready = 1,
    Success,
    Attention,
    Error,
    DictationStart,
    DictationStop,
}

#[cfg(any(target_os = "macos", test))]
impl Cue {
    const ALL: [Self; 6] = [
        Self::Ready,
        Self::Success,
        Self::Attention,
        Self::Error,
        Self::DictationStart,
        Self::DictationStop,
    ];

    fn bit(self) -> u8 {
        1 << (self as u8 - 1)
    }

    #[cfg(target_os = "macos")]
    fn name(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Success => "success",
            Self::Attention => "attention",
            Self::Error => "error",
            Self::DictationStart => "dictation-start",
            Self::DictationStop => "dictation-stop",
        }
    }

    fn wav(self) -> &'static [u8] {
        match self {
            Self::Ready => include_bytes!("../assets/sounds/ready.wav"),
            Self::Success => include_bytes!("../assets/sounds/success.wav"),
            Self::Attention => include_bytes!("../assets/sounds/attention.wav"),
            Self::Error => include_bytes!("../assets/sounds/error.wav"),
            Self::DictationStart => include_bytes!("../assets/sounds/dictation-start.wav"),
            Self::DictationStop => include_bytes!("../assets/sounds/dictation-stop.wav"),
        }
    }
}

/// Called only for raised toasts. Local informational toasts can still be
/// quiet, so eligibility must be checked here too.
#[cfg(any(target_os = "macos", test))]
pub fn cue(n: &Notification) -> Option<Cue> {
    if n.read || n.quiet() {
        return None;
    }
    Some(match n.kind.as_str() {
        "failed" => Cue::Error,
        "machine" if n.important() => Cue::Error,
        "approval" | "question" | "jev" => Cue::Attention,
        "goal" if n.important() => Cue::Attention,
        "goal" => Cue::Success,
        "finished" => Cue::Ready,
        _ => return None,
    })
}

/// One active cue and at most one pending cue; identical active requests
/// disappear and the highest-priority pending request wins. No gather delay.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct Queue {
    current: Option<Cue>,
    pending: Option<Cue>,
}

#[cfg(any(target_os = "macos", test))]
impl Queue {
    fn request_mask(&mut self, mask: u8) -> Option<Cue> {
        Cue::ALL[..4]
            .iter()
            .copied()
            .rev()
            .find(|cue| mask & cue.bit() != 0 && self.current != Some(*cue))
            .and_then(|cue| self.request(cue))
    }

    fn request(&mut self, cue: Cue) -> Option<Cue> {
        if self.current == Some(cue) {
            return None;
        }
        if self.current.is_some() {
            self.pending = Some(self.pending.map_or(cue, |old| old.max(cue)));
            return None;
        }
        self.current = Some(cue);
        Some(cue)
    }

    fn complete(&mut self) -> Option<Cue> {
        self.current = self.pending.take();
        self.current
    }
}

/// Embedded cues are 24 kHz mono 16-bit PCM WAVs with a 44-byte header.
#[cfg(any(target_os = "macos", test))]
const BYTES_PER_SECOND: u64 = 48_000;

#[cfg(any(target_os = "macos", test))]
fn duration(wav: &[u8]) -> std::time::Duration {
    let data = u64::try_from(wav.len().saturating_sub(44)).expect("embedded cues fit in u64");
    std::time::Duration::from_nanos(data * 1_000_000_000 / BYTES_PER_SECOND)
}

/// System Sound Services plays files, so the cues are written once to a
/// per-user cache directory, named by content length.
#[cfg(target_os = "macos")]
fn files() -> Result<[std::path::PathBuf; 6], String> {
    use std::io::Write;
    let dir = std::env::temp_dir().join("ev-view-sounds");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let write = |cue: Cue| -> Result<std::path::PathBuf, String> {
        let wav = cue.wav();
        let path = dir.join(format!("{}-{}.wav", cue.name(), wav.len()));
        if std::fs::read(&path).is_ok_and(|have| have == wav) {
            return Ok(path);
        }
        let temp = dir.join(format!(".{}-{}", cue.name(), std::process::id()));
        std::fs::File::create(&temp)
            .and_then(|mut f| f.write_all(wav))
            .and_then(|()| std::fs::rename(&temp, &path))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    };
    let [ready, success, attention, error, start, stop] = Cue::ALL.map(write);
    Ok([ready?, success?, attention?, error?, start?, stop?])
}

/// Whether Settings leaves notification sounds on. The settings file is
/// read again only when it changes, and only on the sound worker.
#[cfg(target_os = "macos")]
#[derive(Default)]
struct Enabled {
    read: bool,
    seen: Option<std::time::SystemTime>,
    on: bool,
}

#[cfg(target_os = "macos")]
impl Enabled {
    fn check(&mut self) -> bool {
        let Ok(path) = crate::settings::store::path() else {
            return true;
        };
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if !self.read || self.seen != modified {
            (self.read, self.seen) = (true, modified);
            // an unreadable file keeps the default: sounds on.
            self.on = !crate::settings::store::load(path).is_ok_and(|s| s.form.sounds_off);
        }
        self.on
    }
}

#[cfg(target_os = "macos")]
mod service {
    use super::{Cue, Enabled, Queue, duration, files, macos};
    use ev_gui::BorrowAppContext;
    use std::sync::{
        Arc,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc,
    };
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    /// A cue's tail before the next one in a burst starts.
    const TAIL: Duration = Duration::from_millis(200);

    struct Requests {
        // a single priority slot, not a FIFO; the channel only wakes the worker.
        pending: Arc<AtomicU8>,
        microphone: Arc<AtomicU64>,
        next_generation: AtomicU64,
        wake: mpsc::SyncSender<()>,
    }

    impl Requests {
        fn post(&self, cue: Cue) {
            // preserve identities until the worker can exclude active duplicates.
            self.pending.fetch_or(cue.bit(), Ordering::Release);
            let _ = self.wake.try_send(());
        }
    }

    #[derive(Default)]
    pub struct Sounds {
        requests: Option<Arc<Requests>>,
        worker: Option<JoinHandle<()>>,
    }

    impl ev_gui::Global for Sounds {}

    impl Sounds {
        fn start() -> Self {
            let (wake, rx) = mpsc::sync_channel(1);
            let pending = Arc::new(AtomicU8::new(0));
            let slot = pending.clone();
            let microphone = Arc::new(AtomicU64::new(0));
            let mic = microphone.clone();
            let worker = std::thread::Builder::new()
                .name("notification-sound".into())
                .spawn(move || {
                    if let Err(err) = run(&rx, &slot, &mic) {
                        // no recursive error toast if audio itself is unavailable.
                        eprintln!("ev-view: notification sounds unavailable: {err}");
                    }
                });
            match worker {
                Ok(worker) => Self {
                    requests: Some(Arc::new(Requests {
                        pending,
                        microphone,
                        next_generation: AtomicU64::new(0),
                        wake,
                    })),
                    worker: Some(worker),
                },
                Err(err) => {
                    eprintln!("ev-view: cannot start the notification sound worker: {err}");
                    Self::default()
                }
            }
        }
    }

    /// Waits for a request, or until `deadline` when a cue is playing. An
    /// idle worker blocks without waking.
    fn receive(
        rx: &mpsc::Receiver<()>,
        deadline: Option<Instant>,
    ) -> Result<(), mpsc::RecvTimeoutError> {
        let Some(deadline) = deadline else {
            return rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected);
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(mpsc::RecvTimeoutError::Timeout);
        }
        rx.recv_timeout(remaining)
    }

    fn run(rx: &mpsc::Receiver<()>, slot: &AtomicU8, microphone: &AtomicU64) -> Result<(), String> {
        let mut sounds: Option<[macos::Sound; 6]> = None;
        let mut enabled = Enabled::default();
        let mut queue = Queue::default();
        let mut deadline = None;
        let mut microphone_seen = 0;
        loop {
            let next = match receive(rx, deadline) {
                Ok(()) => {
                    let request = slot.swap(0, Ordering::AcqRel);
                    let mic = microphone.load(Ordering::Acquire);
                    if enabled.check() {
                        if mic != microphone_seen {
                            // capture cues never wait behind notification bursts. only
                            // the latest state survives if capture stops before playback.
                            if sounds.is_none() {
                                sounds = Some(register()?);
                            }
                            let mic = microphone.load(Ordering::Acquire);
                            microphone_seen = mic;
                            let cue = if mic & 1 == 1 {
                                Cue::DictationStart
                            } else {
                                Cue::DictationStop
                            };
                            sounds.as_ref().unwrap()[cue as usize - 1].play();
                        }
                        queue.request_mask(request)
                    } else {
                        microphone_seen = mic;
                        None
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    deadline = None;
                    queue.complete()
                }
            };
            let Some(cue) = next else { continue };
            if sounds.is_none() {
                // the first cue registers the files; startup does no audio work.
                sounds = Some(register()?);
            }
            if let Some(sounds) = &sounds {
                sounds[cue as usize - 1].play();
            }
            deadline = Some(Instant::now() + duration(cue.wav()) + TAIL);
        }
    }

    fn register() -> Result<[macos::Sound; 6], String> {
        let [ready, success, attention, error, start, stop] =
            files()?.map(|path| macos::Sound::new(&path));
        Ok([ready?, success?, attention?, error?, start?, stop?])
    }

    /// Owned by a helper, so cancellation still sounds after the view is gone.
    #[derive(Default)]
    pub struct Dictation {
        requests: Option<std::sync::Weak<Requests>>,
        generation: u64,
        recording: bool,
    }

    impl Dictation {
        pub fn new(cx: &ev_gui::App) -> Self {
            let Some(requests) = cx.try_global::<Sounds>().and_then(|s| s.requests.as_ref()) else {
                return Self::default();
            };
            Self {
                requests: Some(Arc::downgrade(requests)),
                generation: requests.next_generation.fetch_add(1, Ordering::Relaxed) + 1,
                recording: false,
            }
        }

        pub fn recording(&mut self, recording: bool) {
            if self.recording == recording {
                return;
            }
            self.recording = recording;
            if let Some(requests) = self.requests.as_ref().and_then(std::sync::Weak::upgrade) {
                // a canceled helper may finish after a newer recording is ready.
                // its late cut must not announce that the new microphone is off.
                let state = self.generation << 1 | u64::from(recording);
                if requests
                    .microphone
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                        (current >> 1 <= self.generation).then_some(state)
                    })
                    .is_ok()
                {
                    let _ = requests.wake.try_send(());
                }
            }
        }
    }

    /// Only normal window startup calls this, never shared setup, tests or perf.
    pub fn init(cx: &mut ev_gui::App) {
        let enabled = std::env::var_os("EV_VIEW_SOUNDS").is_none_or(|v| v != "0");
        cx.set_global(if enabled {
            Sounds::start()
        } else {
            Sounds::default()
        });
        cx.on_app_quit(|cx| {
            let worker = cx.update_global::<Sounds, _>(|sounds, _| {
                sounds.requests.take();
                sounds.worker.take()
            });
            cx.background_executor().spawn(async move {
                if let Some(worker) = worker {
                    let _ = worker.join();
                }
            })
        })
        .detach();
    }

    pub fn notify(n: &ev_client::Notification, cx: &ev_gui::App) {
        if let Some(cue) = super::cue(n)
            && let Some(sounds) = cx.try_global::<Sounds>()
            && let Some(requests) = &sounds.requests
        {
            requests.post(cue);
        }
    }

    #[cfg(test)]
    pub fn test_sink(cx: &mut ev_gui::App) -> impl Fn() -> Option<Cue> + use<> {
        let (wake, rx) = mpsc::sync_channel(1);
        let pending = Arc::new(AtomicU8::new(0));
        let microphone = Arc::new(AtomicU64::new(0));
        cx.set_global(Sounds {
            requests: Some(Arc::new(Requests {
                pending: pending.clone(),
                microphone: microphone.clone(),
                next_generation: AtomicU64::new(0),
                wake,
            })),
            worker: None,
        });
        let microphone_seen = std::cell::Cell::new(0);
        move || {
            rx.try_recv().ok()?;
            let mic = microphone.load(Ordering::Acquire);
            if mic != microphone_seen.replace(mic) {
                return Some(if mic & 1 == 1 {
                    Cue::DictationStart
                } else {
                    Cue::DictationStop
                });
            }
            let value = pending.swap(0, Ordering::AcqRel);
            Cue::ALL.into_iter().rev().find(|c| value & c.bit() != 0)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[ev_gui::test]
        fn late_canceled_helper_cannot_sound_a_cut_during_new_recording(
            cx: &mut ev_gui::TestAppContext,
        ) {
            let (take, mut old, mut new) = cx.update(|cx| {
                let take = super::test_sink(cx);
                (take, Dictation::new(cx), Dictation::new(cx))
            });
            old.recording(true);
            assert_eq!(take(), Some(Cue::DictationStart));
            new.recording(true);
            assert_eq!(take(), Some(Cue::DictationStart));
            old.recording(false);
            assert_eq!(take(), None, "the old helper no longer owns capture cues");
            new.recording(false);
            assert_eq!(take(), Some(Cue::DictationStop));
        }

        #[ev_gui::test]
        fn helper_cues_coalesce_to_latest_state_and_do_not_keep_service_alive(
            cx: &mut ev_gui::TestAppContext,
        ) {
            let (take, mut cues) = cx.update(|cx| {
                let take = super::test_sink(cx);
                (take, Dictation::new(cx))
            });
            cues.recording(true);
            cues.recording(false);
            assert_eq!(take(), Some(Cue::DictationStop));
            assert_eq!(take(), None);
            cx.update(|cx| {
                cx.set_global(Sounds::default());
            });
            assert!(cues.requests.as_ref().unwrap().upgrade().is_none());
            cues.recording(true);
            assert_eq!(take(), None);
        }

        #[test]
        fn queued_requests_cannot_starve_the_playback_deadline() {
            let (wake, rx) = mpsc::sync_channel(1);
            wake.try_send(()).unwrap();
            assert_eq!(
                receive(&rx, Some(Instant::now())),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            assert_eq!(
                rx.try_recv(),
                Ok(()),
                "the request remains for the next cue"
            );
        }

        #[test]
        fn an_idle_worker_waits_without_a_deadline() {
            let (wake, rx) = mpsc::sync_channel(1);
            wake.try_send(()).unwrap();
            assert_eq!(receive(&rx, None), Ok(()));
            drop(wake);
            assert_eq!(
                receive(&rx, None),
                Err(mpsc::RecvTimeoutError::Disconnected)
            );
        }

        #[test]
        fn active_duplicate_does_not_erase_a_different_pending_cue() {
            let (wake, rx) = mpsc::sync_channel(1);
            let requests = Requests {
                pending: Arc::new(AtomicU8::new(0)),
                microphone: Arc::new(AtomicU64::new(0)),
                next_generation: AtomicU64::new(0),
                wake,
            };
            let mut queue = Queue::default();
            assert_eq!(queue.request(Cue::Error), Some(Cue::Error));
            requests.post(Cue::Attention);
            requests.post(Cue::Error);
            rx.try_recv().unwrap();
            let request = requests.pending.swap(0, Ordering::AcqRel);
            queue.request_mask(request);
            assert_eq!(queue.complete(), Some(Cue::Attention));
        }

        #[test]
        fn full_wakeup_slot_keeps_the_highest_priority_without_blocking() {
            let (wake, rx) = mpsc::sync_channel(1);
            let requests = Requests {
                pending: Arc::new(AtomicU8::new(0)),
                microphone: Arc::new(AtomicU64::new(0)),
                next_generation: AtomicU64::new(0),
                wake,
            };
            for _ in 0..1000 {
                requests.post(Cue::Ready);
                requests.post(Cue::Error);
                requests.post(Cue::Attention);
            }
            assert_eq!(rx.try_recv(), Ok(()));
            let mask = requests.pending.swap(0, Ordering::AcqRel);
            let mut queue = Queue::default();
            assert_eq!(queue.request_mask(mask), Some(Cue::Error));
            assert!(rx.try_recv().is_err());
            drop(requests);
            assert_eq!(rx.recv(), Err(mpsc::RecvError));
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
pub use service::test_sink;
#[cfg(target_os = "macos")]
pub use service::{Dictation, init, notify};

#[cfg(not(target_os = "macos"))]
pub fn init(_: &mut ev_gui::App) {}
#[cfg(not(target_os = "macos"))]
pub fn notify(_: &Notification, _: &ev_gui::App) {}

#[cfg(not(target_os = "macos"))]
#[derive(Default)]
pub struct Dictation;
#[cfg(not(target_os = "macos"))]
impl Dictation {
    pub fn new(_: &ev_gui::App) -> Self {
        Self
    }
    #[allow(clippy::unused_self)] // the macOS cue player's signature
    pub fn recording(&mut self, _: bool) {}
}

/// Explicitly audible, separate from tests: plays each cue through the
/// production path without a server or a window, at the alert volume.
pub fn demo() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::time::{Duration, Instant};
        println!("{}", include_str!("../assets/sounds/LICENSE.cuelume"));
        let started = Instant::now();
        let [ready, success, attention, error, start, stop] =
            files()?.map(|path| macos::Sound::new(&path));
        let sounds = [ready?, success?, attention?, error?, start?, stop?];
        println!("registration: {:?}", started.elapsed());
        for cue in Cue::ALL {
            let trigger = Instant::now();
            sounds[cue as usize - 1].play();
            println!("{cue:?}: play call {:?}", trigger.elapsed());
            std::thread::sleep(duration(cue.wav()) + Duration::from_millis(250));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    Err("notification sounds require macOS".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_cues_use_structured_state_and_suppress_quiet_or_read() {
        let mut n = crate::notify::tests::note("session/a", "x", 1);
        for (kind, level, expected) in [
            ("finished", "normal", Some(Cue::Ready)),
            ("goal", "normal", Some(Cue::Success)),
            ("goal", "important", Some(Cue::Attention)),
            ("approval", "important", Some(Cue::Attention)),
            ("question", "important", Some(Cue::Attention)),
            ("jev", "important", Some(Cue::Attention)),
            ("failed", "important", Some(Cue::Error)),
            ("machine", "important", Some(Cue::Error)),
            ("machine", "normal", None),
            ("subagents", "quiet", None),
            ("finished", "quiet", None),
            ("unknown", "normal", None),
        ] {
            n.kind = kind.into();
            n.level = level.into();
            assert_eq!(cue(&n), expected, "{kind}/{level}");
            n.read = true;
            assert_eq!(cue(&n), None, "read {kind}");
            n.read = false;
        }
    }

    #[test]
    fn bursts_keep_one_pending_priority_and_drop_active_duplicates() {
        let mut queue = Queue::default();
        assert_eq!(queue.request_mask(Cue::Ready.bit()), Some(Cue::Ready));
        assert_eq!(queue.request(Cue::Success), None);
        assert_eq!(queue.request(Cue::Error), None);
        assert_eq!(queue.request(Cue::Attention), None);
        assert_eq!(queue.request(Cue::Ready), None);
        assert_eq!(queue.complete(), Some(Cue::Error));
        assert_eq!(queue.request(Cue::Error), None);
        assert_eq!(queue.complete(), None);
        assert_eq!(queue.request(Cue::Attention), Some(Cue::Attention));
    }

    #[test]
    fn dictation_cues_are_quiet_and_brief() {
        for cue in [Cue::DictationStart, Cue::DictationStop] {
            assert_eq!(duration(cue.wav()), std::time::Duration::from_millis(100));
            let peak = cue.wav()[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]).unsigned_abs())
                .max()
                .unwrap();
            assert!(
                peak > 0 && peak <= 1_147,
                "capture cues peak below -29 dBFS"
            );
        }
    }

    #[test]
    fn embedded_cues_are_short_distinct_mono_pcm() {
        const HEADER: &[u8] =
            b"WAVEfmt \x10\0\0\0\x01\0\x01\0\xc0\x5d\0\0\x80\xbb\0\0\x02\0\x10\0data";
        for (i, cue) in Cue::ALL.into_iter().enumerate() {
            let wav = cue.wav();
            assert_eq!(&wav[..4], b"RIFF");
            assert_eq!(&wav[8..40], HEADER, "{cue:?} is 24 kHz mono 16-bit PCM");
            let size = |at: usize| u32::from_le_bytes(wav[at..at + 4].try_into().unwrap()) as usize;
            assert_eq!(size(4) + 8, wav.len());
            assert_eq!(size(40) + 44, wav.len());
            let length = duration(wav);
            assert!(
                length >= std::time::Duration::from_millis(100)
                    && length < std::time::Duration::from_secs(1)
            );
            for other in &Cue::ALL[..i] {
                assert_ne!(wav, other.wav());
            }
        }
    }
}
