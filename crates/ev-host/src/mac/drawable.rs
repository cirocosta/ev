//! A single outstanding ordinary Metal drawable request per window.

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSRect, NSSize};
use objc2_metal::{MTLDrawable, MTLTexture};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer, CATransaction};

use super::app::{Queued, post};
use super::guard::try_appkit;
use super::window::WindowShared;
use crate::WindowId;

type Drawable = Retained<ProtocolObject<dyn CAMetalDrawable>>;

const INITIAL_RETRY: Duration = Duration::from_millis(16);
const MAX_RETRY: Duration = Duration::from_millis(250);

/// The target a native window can offer for the current frame.
pub enum MetalTarget {
    Layer(Retained<CAMetalLayer>),
    Drawable {
        texture: Retained<ProtocolObject<dyn MTLTexture>>,
        drawable: Retained<ProtocolObject<dyn MTLDrawable>>,
    },
    Pending,
}

impl MetalTarget {
    fn acquired(drawable: Drawable) -> Self {
        Self::Drawable {
            texture: drawable.texture(),
            // The renderer needs MTLDrawable, which cannot expose the layer.
            drawable: ProtocolObject::from_retained(drawable),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Geometry(pub NSRect, pub f64);

impl Geometry {
    fn backing(self) -> NSSize {
        NSSize::new(
            (self.0.size.width * self.1).round(),
            (self.0.size.height * self.1).round(),
        )
    }

    #[allow(clippy::cast_precision_loss)] // a drawable's dimensions fit exactly in f64
    fn matches(self, drawable: &Drawable) -> bool {
        let texture = drawable.texture();
        self.backing() == NSSize::new(texture.width() as f64, texture.height() as f64)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct LayerChanges {
    geometry: Option<Geometry>,
    transaction: Option<bool>,
    display_sync: Option<bool>,
}

struct Layer(Retained<CAMetalLayer>);
struct Acquired(Drawable);

// SAFETY: CAMetalLayer supports nextDrawable on a render thread. The worker
// only calls that selector, with exclusive access from send through receipt.
// The window defers layer settings and direct acquisition while it waits.
unsafe impl Send for Layer {}
// SAFETY: the worker hands off a retained drawable and never accesses it again.
unsafe impl Send for Acquired {}

enum Slot {
    Idle,
    Acquiring { current: bool },
    Ready(Drawable),
}

enum Resume {
    Frame,
    Acquire,
}

pub(super) struct Acquisition {
    send: SyncSender<Layer>,
    receive: Receiver<Option<Acquired>>,
    slot: Slot,
    retry_delay: Duration,
    retry_due: Option<Instant>,
}

impl Acquisition {
    pub(super) fn start(window: WindowId) -> std::io::Result<Self> {
        let (send, requests) = sync_channel::<Layer>(1);
        let (replies, receive) = sync_channel(1);
        std::thread::Builder::new()
            .name("ev drawable".into())
            .spawn(move || {
                while let Ok(layer) = requests.recv() {
                    let drawable = autoreleasepool(|_| {
                        try_appkit("acquire Metal drawable", || layer.0.nextDrawable())
                            .flatten()
                            .map(Acquired)
                    });
                    drop(layer);
                    if replies.send(drawable).is_err() {
                        break;
                    }
                    DispatchQueue::main().exec_async(move || post(Queued::DrawableReady(window)));
                }
            })?;
        Ok(Self {
            send,
            receive,
            slot: Slot::Idle,
            retry_delay: INITIAL_RETRY,
            retry_due: None,
        })
    }

    pub(super) fn busy(&self) -> bool {
        matches!(self.slot, Slot::Acquiring { .. })
    }

    pub(super) fn request(&mut self, layer: &Retained<CAMetalLayer>) {
        if matches!(self.slot, Slot::Idle) && self.retry_due.is_none() {
            self.send
                .try_send(Layer(layer.clone()))
                .expect("idle drawable worker");
            self.slot = Slot::Acquiring { current: true };
        }
    }

    pub(super) fn take(&mut self) -> Option<Drawable> {
        if matches!(self.slot, Slot::Ready(_))
            && let Slot::Ready(drawable) = std::mem::replace(&mut self.slot, Slot::Idle)
        {
            return Some(drawable);
        }
        None
    }

    pub(super) fn invalidate(&mut self) {
        self.retry_delay = INITIAL_RETRY;
        self.retry_due = None;
        self.slot = if self.busy() {
            Slot::Acquiring { current: false }
        } else {
            Slot::Idle
        };
    }

    /// Retires the acquisition and decides whether it can answer a missed frame.
    fn receive(&mut self, geometry: Option<Geometry>) -> Option<Resume> {
        let Slot::Acquiring { current } = self.slot else {
            return None;
        };
        let reply = self.receive.try_recv().ok()?;
        let slot = match reply {
            Some(Acquired(drawable))
                if current && geometry.is_some_and(|target| target.matches(&drawable)) =>
            {
                Slot::Ready(drawable)
            }
            _ => Slot::Idle,
        };
        let resume = if matches!(slot, Slot::Ready(_)) || !current {
            self.retry_delay = INITIAL_RETRY;
            Resume::Frame
        } else {
            Resume::Acquire
        };
        self.slot = slot;
        Some(resume)
    }

    fn schedule_retry(&mut self, window: WindowId) {
        if self.retry_due.is_some() || !matches!(self.slot, Slot::Idle) {
            return;
        }
        let delay = self.retry_delay;
        let due = Instant::now() + delay;
        let when = DispatchTime::try_from(delay).expect("bounded drawable retry");
        if DispatchQueue::main()
            .after(when, move || post(Queued::RetryDrawable(window, due)))
            .is_ok()
        {
            self.retry_due = Some(due);
        }
        self.retry_delay = (self.retry_delay * 2).min(MAX_RETRY);
    }
}

impl WindowShared {
    pub(super) fn invalidate_drawable(&self) {
        if let Some(acquisition) = self.acquisition.borrow_mut().as_mut() {
            acquisition.invalidate();
        }
    }

    pub(super) fn prefetch_drawable(&self) {
        if self.is_visible()
            && !self.transaction.get()
            && let Some(acquisition) = self.acquisition.borrow_mut().as_mut()
        {
            acquisition.request(&self.layer);
        }
    }

    pub(super) fn sync_geometry(&self, geometry: Geometry) {
        if self.geometry.replace(Some(geometry)) != Some(geometry) {
            self.invalidate_drawable();
            let mut changes = self.layer_changes.get();
            changes.geometry = Some(geometry);
            self.layer_changes.set(changes);
            self.apply_layer_changes();
            if self.drawable_needed.get() {
                self.schedule_drawable_retry();
            }
        }
    }

    pub(super) fn set_transaction(&self, enabled: bool) {
        if self.transaction.replace(enabled) != enabled {
            if enabled {
                self.invalidate_drawable();
            }
            let mut changes = self.layer_changes.get();
            changes.transaction = Some(enabled);
            self.layer_changes.set(changes);
            self.apply_layer_changes();
        }
    }

    pub(super) fn set_layer_display_sync(&self, enabled: bool) {
        self.invalidate_drawable();
        let mut changes = self.layer_changes.get();
        changes.display_sync = Some(enabled);
        self.layer_changes.set(changes);
        self.apply_layer_changes();
        if self.drawable_needed.get() {
            self.schedule_drawable_retry();
        }
    }

    fn apply_layer_changes(&self) {
        if self
            .acquisition
            .borrow()
            .as_ref()
            .is_some_and(Acquisition::busy)
        {
            return;
        }
        let changes = self.layer_changes.take();
        if let Some(geometry @ Geometry(bounds, scale)) = changes.geometry {
            // implicit animations would make the layer trail the window edge.
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.layer.setFrame(bounds);
            self.layer.setContentsScale(scale);
            self.layer.setDrawableSize(geometry.backing());
            CATransaction::commit();
        }
        if let Some(enabled) = changes.transaction {
            self.layer.setPresentsWithTransaction(enabled);
        }
        if let Some(enabled) = changes.display_sync {
            self.layer.setDisplaySyncEnabled(enabled);
        }
    }

    fn schedule_drawable_retry(&self) {
        if self.is_visible()
            && !self.transaction.get()
            && let Some(acquisition) = self.acquisition.borrow_mut().as_mut()
        {
            acquisition.schedule_retry(self.id);
        }
    }

    pub(super) fn draw_target(&self, resize: bool) -> MetalTarget {
        // A reply can arrive during the build, before its wake runs on main.
        if !resize
            && !self.transaction.get()
            && matches!(self.receive_drawable(), Some(Resume::Acquire))
        {
            self.schedule_drawable_retry();
        }
        let mut acquisition_borrow = self.acquisition.borrow_mut();
        let Some(acquisition) = acquisition_borrow.as_mut() else {
            return MetalTarget::Layer(self.layer.clone());
        };
        if resize {
            if self.transaction.get() && !acquisition.busy() {
                self.drawable_needed.set(false);
                drop(acquisition_borrow);
                let target = autoreleasepool(|_| {
                    try_appkit("acquire resize drawable", || self.layer.nextDrawable())
                        .flatten()
                        .map_or(MetalTarget::Pending, MetalTarget::acquired)
                });
                if matches!(target, MetalTarget::Pending) {
                    self.retry_after_resize();
                }
                return target;
            }
        } else if !self.transaction.get() {
            if let Some(drawable) = acquisition.take() {
                self.drawable_needed.set(false);
                return MetalTarget::acquired(drawable);
            }
            acquisition.request(&self.layer);
        } else {
            return MetalTarget::Pending;
        }
        self.drawable_needed.set(true);
        MetalTarget::Pending
    }

    fn receive_drawable(&self) -> Option<Resume> {
        let resume = self
            .acquisition
            .borrow_mut()
            .as_mut()
            .and_then(|acquisition| acquisition.receive(self.geometry.get()))?;
        self.apply_layer_changes();
        Some(resume)
    }

    pub(super) fn drawable_ready(&self) {
        let Some(resume) = self.receive_drawable() else {
            return;
        };
        if !self.is_visible() {
            return;
        }
        match resume {
            Resume::Frame => {
                if self.drawable_needed.replace(false) {
                    self.resume_drawable_frame();
                }
            }
            Resume::Acquire => {
                // The surface can be temporarily unavailable despite the
                // visible bit. Pace acquisition even if no draw has missed
                // yet, so the next update cannot bypass the retry delay.
                self.schedule_drawable_retry();
            }
        }
    }

    pub(super) fn retry_drawable(&self, due: Instant) {
        let mut acquisition = self.acquisition.borrow_mut();
        let Some(acquisition) = acquisition
            .as_mut()
            .filter(|slot| slot.retry_due == Some(due))
        else {
            return;
        };
        acquisition.retry_due = None;
        if self.drawable_needed.get() && self.is_visible() && !self.transaction.get() {
            acquisition.request(&self.layer);
        }
    }
}
