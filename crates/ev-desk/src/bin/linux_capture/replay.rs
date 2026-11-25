//! Fixed-cadence synthetic SDL input. The producer runs independently of
//! the UI so a wait on the UI does not silently slow the offered load.
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ev_draw::linux_egl::SdlWake;

pub struct Settings {
    pub count: u32,
    pub interval: Duration,
}

impl Settings {
    pub fn read(live: Duration) -> io::Result<Option<Self>> {
        let count: u32 = std::env::var("EV_LINUX_SDL_REPLAY_COUNT")
            .ok()
            .map_or(Ok(0), |v| v.parse())
            .map_err(io::Error::other)?;
        let us: u64 = std::env::var("EV_LINUX_SDL_REPLAY_US")
            .ok()
            .map_or(Ok(8_333), |v| v.parse())
            .map_err(io::Error::other)?;
        let interval = Duration::from_micros(us);
        if count == 0 {
            return Ok(None);
        }
        if count > 600
            || !(2_000..=50_000).contains(&us)
            || live < interval * count + Duration::from_millis(1_000)
        {
            return Err(io::Error::other(
                "SDL replay needs ≤600 events, 2000–50000 us intervals and ≥1 s additional live time",
            ));
        }
        Ok(Some(Self { count, interval }))
    }
}

pub const SELECTION_ROUNDS: u32 = 12;

pub struct Replay {
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<u32>>,
}

impl Replay {
    pub fn start(settings: &Settings, wake: SdlWake, at: (i32, i32)) -> io::Result<Self> {
        let Settings { count, interval } = *settings;
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let thread = thread::Builder::new()
            .name("desk-linux-replay".into())
            .spawn(move || {
                let start = Instant::now() + Duration::from_millis(250);
                let mut sent = 0;
                for i in 0..count {
                    let at_time = start + interval * i;
                    thread::sleep(at_time.saturating_duration_since(Instant::now()));
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    // Upward line movement in Desk's feed away from the tail.
                    sent += u32::from(wake.push_replay_wheel(at, 3));
                }
                sent
            })?;
        Ok(Self {
            cancelled,
            thread: Some(thread),
        })
    }

    pub fn start_selection(wake: SdlWake, targets: [(i32, i32); 2]) -> io::Result<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let thread = thread::Builder::new()
            .name("desk-linux-selection".into())
            .spawn(move || {
                let start = Instant::now() + Duration::from_millis(250);
                let mut sent = 0;
                for i in 0..SELECTION_ROUNDS {
                    let point = targets[i as usize % 2];
                    for step in 0_u8..6 {
                        let at =
                            start + Duration::from_millis(u64::from(i * 200 + u32::from(step) * 8));
                        thread::sleep(at.saturating_duration_since(Instant::now()));
                        if stop.load(Ordering::Acquire) {
                            return sent;
                        }
                        let queued = if step < 4 {
                            wake.push_replay_button(point, step % 2 == 0, 1 + step / 2)
                        } else {
                            wake.push_replay_copy(step == 4)
                        };
                        sent += u32::from(queued);
                    }
                }
                sent
            })?;
        Ok(Self {
            cancelled,
            thread: Some(thread),
        })
    }

    pub fn finish(mut self) -> io::Result<u32> {
        self.join()
    }

    fn join(&mut self) -> io::Result<u32> {
        self.cancelled.store(true, Ordering::Release);
        self.thread.take().map_or(Ok(0), |t| {
            t.join()
                .map_err(|_| io::Error::other("SDL replay worker panicked"))
        })
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        let _ = self.join();
    }
}
