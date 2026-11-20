//! A single outstanding diagnostic PNG. Copy, row flip and compression
//! never run on the native worker's event thread.

use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use super::presenter::Snapshot;

struct Job {
    path: PathBuf,
    pixels: Vec<u8>,
    width: usize,
    height: usize,
}

pub struct Writer {
    tx: Option<mpsc::SyncSender<Job>>,
    result: mpsc::Receiver<io::Result<()>>,
    thread: Option<JoinHandle<()>>,
    busy: bool,
}

impl Writer {
    pub fn new() -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        let (replies, result) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("desk-linux-png".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let frame = Snapshot::from_gl(job.pixels, job.width, job.height);
                    let written = write_atomically(&job.path, &frame);
                    if replies.try_send(written).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            tx: Some(tx),
            result,
            thread: Some(thread),
            busy: false,
        })
    }

    pub fn pending(&mut self) -> io::Result<bool> {
        if self.busy {
            match self.result.try_recv() {
                Ok(result) => {
                    self.busy = false;
                    result?;
                }
                Err(mpsc::TryRecvError::Empty) => (),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(io::Error::other("PNG writer stopped"));
                }
            }
        }
        Ok(self.busy)
    }

    pub fn submit(
        &mut self,
        path: PathBuf,
        pixels: Vec<u8>,
        (width, height): (usize, usize),
    ) -> io::Result<()> {
        if self.pending()? {
            return Err(io::Error::other(
                "a diagnostic PNG is already being written",
            ));
        }
        self.tx
            .as_ref()
            .expect("writer is open")
            .try_send(Job {
                path,
                pixels,
                width,
                height,
            })
            .map_err(|_| io::Error::other("diagnostic PNG queue unavailable"))?;
        self.busy = true;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.join()?;
        self.pending()?;
        Ok(())
    }

    fn join(&mut self) -> io::Result<()> {
        drop(self.tx.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            return Err(io::Error::other("diagnostic PNG writer panicked"));
        }
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

fn write_atomically(path: &std::path::Path, frame: &Snapshot<'_>) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}-desk-tmp", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = super::encode_png(file, frame).and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    written
}
