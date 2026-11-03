//! Bounded capture of Chrome's stderr, for startup failures.
use crate::{Result, err};
use std::{
    io::Read,
    process::ChildStderr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

pub(super) struct Diagnostics {
    stop: Arc<AtomicBool>,
    text: Arc<Mutex<Vec<u8>>>,
    reader: Option<std::thread::JoinHandle<()>>,
}
impl Diagnostics {
    pub(super) fn new(mut output: ChildStderr) -> Result<Self> {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        fcntl(&output, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|e| err(e.to_string()))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let text = Arc::new(Mutex::new(Vec::new()));
        let captured = text.clone();
        let reader = thread::spawn(move || {
            let mut bytes = [0u8; 8192];
            loop {
                match output.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Ok(mut text) = captured.lock() {
                            let keep = n.min(4096usize.saturating_sub(text.len()));
                            text.extend_from_slice(&bytes[..keep]);
                        }
                        if stopping.load(Ordering::Acquire) {
                            break;
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        if stopping.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            stop,
            text,
            reader: Some(reader),
        })
    }
    pub(super) fn text(&self) -> String {
        self.text.lock().map_or_else(
            |_| String::new(),
            |text| String::from_utf8_lossy(&text).into_owned(),
        )
    }
    pub(super) fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
impl Drop for Diagnostics {
    fn drop(&mut self) {
        self.stop();
    }
}
