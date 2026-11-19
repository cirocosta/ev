//! A single outstanding ordinary Metal drawable request per window.

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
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

pub(super) struct Acquisition {
    send: SyncSender<Layer>,
    receive: Receiver<Option<Acquired>>,
    slot: Slot,
}

impl Acquisition {
    pub(super) fn start(window: WindowId) -> std::io::Result<Self> {
        let (send, requests) = sync_channel::<Layer>(1);
        let (replies, receive) = sync_channel(1);
        std::thread::Builder::new()
            .name("ev drawable".into())
            .spawn(move || {
                while let Ok(layer) = requests.recv() {
                    let started = Instant::now();
                    let drawable = autoreleasepool(|_| {
                        try_appkit("acquire Metal drawable", || layer.0.nextDrawable())
                            .flatten()
                            .map(Acquired)
                    });
                    drop(layer);
                    if drawable.is_none() {
                        // a visible bit can outlive the surface, e.g. during a
                        // screen change. Pace a fast nil reply before retrying.
                        let wait = Duration::from_millis(16).saturating_sub(started.elapsed());
                        if !wait.is_zero() {
                            std::thread::sleep(wait);
                        }
                    }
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
        })
    }

    pub(super) fn busy(&self) -> bool {
        matches!(self.slot, Slot::Acquiring { .. })
    }

    pub(super) fn request(&mut self, layer: &Retained<CAMetalLayer>) {
        if matches!(self.slot, Slot::Idle) {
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
        self.slot = if self.busy() {
            Slot::Acquiring { current: false }
        } else {
            Slot::Idle
        };
    }

    pub(super) fn receive(&mut self, geometry: Option<Geometry>) -> bool {
        let Slot::Acquiring { current } = self.slot else {
            return false;
        };
        let Ok(reply) = self.receive.try_recv() else {
            return false;
        };
        self.slot = match (current, reply) {
            (true, Some(Acquired(drawable)))
                if geometry.is_some_and(|target| target.matches(&drawable)) =>
            {
                Slot::Ready(drawable)
            }
            _ => Slot::Idle,
        };
        true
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

    pub(super) fn draw_target(&self, resize: bool) -> MetalTarget {
        let mut acquisition_borrow = self.acquisition.borrow_mut();
        let Some(acquisition) = acquisition_borrow.as_mut() else {
            return MetalTarget::Layer(self.layer.clone());
        };
        if resize {
            if self.transaction.get() && !acquisition.busy() {
                self.drawable_needed.set(false);
                drop(acquisition_borrow);
                return try_appkit("acquire resize drawable", || self.layer.nextDrawable())
                    .flatten()
                    .map_or(MetalTarget::Pending, MetalTarget::acquired);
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

    pub(super) fn drawable_ready(&self) {
        let received = self
            .acquisition
            .borrow_mut()
            .as_mut()
            .is_some_and(|acquisition| acquisition.receive(self.geometry.get()));
        if !received {
            return;
        }
        self.apply_layer_changes();
        if self.drawable_needed.replace(false) && self.is_visible() {
            self.resume_drawable_frame();
        }
    }
}
