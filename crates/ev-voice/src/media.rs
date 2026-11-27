//! Capture and playout boundary for the shared room controller.
use crate::{
    Error,
    audio::device::{Config, Device},
};
use std::pin::Pin;

use futures_util::{Stream, stream};
use tokio_util::sync::CancellationToken;

pub struct Captured {
    pub generation: u64,
    pub pcm: Vec<u8>,
}

/// Playout and control operations must never wait for a media consumer.
pub trait Port: Send {
    fn generation(&self) -> u64;
    fn play(&self, pcm: Vec<u8>, epoch: u64) -> Result<(), Error>;
    fn interrupt(&self, epoch: u64);
    fn set_muted(&self, muted: bool);
    fn error(&self) -> Option<String>;
    fn close(&mut self) -> Result<(), Error>;
}

pub type Capture = Pin<Box<dyn Stream<Item = Captured> + Send>>;

pub struct Opened {
    pub capture: Capture,
    pub port: Box<dyn Port>,
}

pub type Open = dyn Fn(&CancellationToken) -> Result<Opened, Error> + Send + Sync;

pub(crate) fn device(config: Config, stop: &CancellationToken) -> Result<Opened, Error> {
    let mut device = Device::open_cancellable(config, stop)?;
    let receiver = device.take_capture()?;
    Ok(Opened {
        capture: Box::pin(stream::unfold(receiver, |mut rx| async {
            let frame = rx.recv().await?;
            Some((
                Captured {
                    pcm: frame.pcm,
                    generation: frame.generation,
                },
                rx,
            ))
        })),
        port: Box::new(device),
    })
}

impl Port for Device {
    fn generation(&self) -> u64 {
        self.generation()
    }
    fn play(&self, pcm: Vec<u8>, _: u64) -> Result<(), Error> {
        self.play(pcm)
    }
    fn interrupt(&self, _: u64) {
        self.interrupt();
    }
    fn set_muted(&self, muted: bool) {
        self.set_muted(muted);
    }
    fn error(&self) -> Option<String> {
        self.error()
    }
    fn close(&mut self) -> Result<(), Error> {
        self.close()
    }
}
