//! Private fixed-batch ownership proof, not an application executor.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::{self, ThreadId};
use std::time::Duration;

use ev_draw::geom::{Rect, Scale, Size};
use ev_ui::surface::{Change, Pool, Prepare, PrepareCx, Prepared, Row, RowList, Surface};
use tokio::sync::Notify;

#[path = "render.rs"]
mod render;
pub use render::{CommandChunk, RenderResources};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    Before,
    During,
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub serial: u64,
    pub incarnation: u64,
    pub projection: u64,
    pub width: u32,
    pub scale: u32,
    pub disclosed: bool,
    pub rows: u32,
    pub height: u32,
    pub measured_last_extra: u32,
    pub command_revision: u32,
    pub atlas: u64,
    pub fault: Fault,
}
impl Descriptor {
    pub fn new(serial: u64) -> Self {
        Self {
            serial,
            incarnation: 1,
            projection: 1,
            width: 320.0_f32.to_bits(),
            scale: 2.0_f32.to_bits(),
            disclosed: false,
            rows: 64,
            height: 32.0_f32.to_bits(),
            measured_last_extra: 0.0_f32.to_bits(),
            command_revision: 1,
            atlas: 0,
            fault: Fault::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Row,
    Root,
    Index,
    Pool,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Ready(ThreadId),
    Started(u64),
    Published(u64),
    RetireEntered,
    CreditAvailable,
    WakePosted,
    Failed,
    WaitingReserved,
    IndicesDrained,
    PrepareEntered(u64),
    Prepared {
        serial: u64,
        row: u64,
        width: u32,
    },
    PrepareHeld(u64, u64),
    PoolReady,
    Dropped {
        kind: Kind,
        serial: u64,
        inventory: usize,
        thread: ThreadId,
    },
    PoolDropStarting {
        strong: usize,
        thread: ThreadId,
    },
    Closed,
    EmergencyCleanup,
}

struct RootWitness {
    serial: u64,
    inventory: usize,
    rows: usize,
    root: Weak<Root>,
}
#[derive(Default)]
pub struct Trace {
    events: Mutex<Vec<Event>>,
    roots: Mutex<Vec<RootWitness>>,
    pool: Mutex<Weak<Pool>>,
    changed: Notify,
}
impl Trace {
    fn record(&self, event: Event) {
        lock(&self.events).push(event);
        self.changed.notify_waiters();
    }
    pub fn events(&self) -> Vec<Event> {
        lock(&self.events).clone()
    }
    pub fn has(&self, event: Event) -> bool {
        lock(&self.events).contains(&event)
    }
    pub async fn until(&self, predicate: impl Fn(&[Event]) -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = self.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if predicate(&lock(&self.events)) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("ownership state barrier");
    }
    pub async fn event(&self, event: Event) {
        self.until(|events| events.contains(&event)).await;
    }
    pub fn roots_gone(&self) -> bool {
        lock(&self.roots).iter().all(|w| {
            let root = &w.root;
            // never create a temporary strong UI owner of a live root
            root.strong_count() == 0 && root.upgrade().is_none()
        })
    }
    pub fn rows_dropped(&self, serial: u64) -> usize {
        lock(&self.events).iter().filter(|event| matches!(event, Event::Dropped { kind: Kind::Row, serial: got, .. } if *got == serial)).count()
    }
    pub async fn all_rows_drained(&self) {
        let expected: usize = lock(&self.roots).iter().map(|w| w.rows).sum();
        self.until(|events| {
            events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::Dropped {
                            kind: Kind::Row,
                            ..
                        }
                    )
                })
                .count()
                == expected
        })
        .await;
    }
    pub fn assert_off_ui(&self, ui: ThreadId) {
        let events = self.events();
        let owner = events
            .iter()
            .find_map(|event| match event {
                Event::Ready(id) => Some(*id),
                _ => None,
            })
            .expect("owner ready");
        for w in lock(&self.roots).iter() {
            let serial = &w.serial;
            let inventory = &w.inventory;
            for expected in [Kind::Root, Kind::Index] {
                assert_eq!(events.iter().filter(|event| matches!(event, Event::Dropped { kind, serial: got, inventory: at, .. } if *kind == expected && got == serial && at == inventory)).count(), 1, "every real root/index has one final-field witness");
            }
        }
        for event in events {
            if let Event::Dropped { kind, thread, .. } = event {
                assert_ne!(thread, ui, "{kind:?} last field dropped on UI");
                if kind != Kind::Row {
                    assert_eq!(thread, owner);
                }
            }
        }
    }
    pub fn assert_pool_closed(&self) {
        let events = self.events();
        let start = events
            .iter()
            .position(|e| matches!(e, Event::PoolDropStarting { strong: 1, .. }))
            .expect("owner held actual last Pool Arc");
        let dropped = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Dropped {
                        kind: Kind::Pool,
                        ..
                    }
                )
            })
            .expect("Pool field drop/join returned");
        let closed = events
            .iter()
            .position(|e| *e == Event::Closed)
            .expect("worker closed");
        assert!(start < dropped && dropped < closed);
        assert!(lock(&self.pool).upgrade().is_none());
    }
}

#[derive(Default)]
pub struct Gate {
    held: Mutex<bool>,
    changed: Condvar,
}
impl Gate {
    pub fn hold(&self) {
        *lock(&self.held) = true;
    }
    pub fn release(&self) {
        *lock(&self.held) = false;
        self.changed.notify_all();
    }
    fn pass(&self) {
        let mut held = lock(&self.held);
        while *held {
            held = self
                .changed
                .wait(held)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

struct Witness {
    trace: Arc<Trace>,
    kind: Kind,
    serial: u64,
    inventory: usize,
}
impl Witness {
    fn new(trace: &Arc<Trace>, kind: Kind, serial: u64, inventory: usize) -> Self {
        Self {
            trace: Arc::clone(trace),
            kind,
            serial,
            inventory,
        }
    }
}
impl Drop for Witness {
    fn drop(&mut self) {
        self.trace.record(Event::Dropped {
            kind: self.kind,
            serial: self.serial,
            inventory: self.inventory,
            thread: thread::current().id(),
        });
    }
}

// witnesses follow the actual owned buffers, not a wrapper Drop preamble
struct Payload {
    id: u64,
    serial: u64,
    bytes: Vec<u8>,
    label: String,
    revision: u32,
    height: f32,
    extra: f32,
    _tail: Witness,
}
#[derive(Clone)]
pub struct R(Arc<Payload>);
impl Row for R {
    fn id(&self) -> u64 {
        self.0.id
    }
    fn rev(&self) -> u32 {
        self.0.revision
    }
    fn depth(&self) -> u8 {
        0
    }
}
struct Root {
    rows: Vec<R>,
    reads: std::sync::atomic::AtomicU64,
    _tail: Witness,
}
#[derive(Clone)]
pub struct Rows {
    root: Arc<Root>,
    fail_at: Option<usize>,
}
impl RowList for Rows {
    type Row = R;
    fn len(&self) -> usize {
        self.root.rows.len()
    }
    fn get(&self, index: usize) -> Option<R> {
        self.root.reads.fetch_add(1, Ordering::Relaxed);
        assert_ne!(self.fail_at, Some(index), "injected partial fill failure");
        self.root.rows.get(index).cloned()
    }
}
pub struct Prep {
    trace: Arc<Trace>,
    gate: Arc<Gate>,
    selected: Arc<SelectedPrepare>,
    ticks: Arc<std::sync::atomic::AtomicU64>,
}
impl Prepare for Prep {
    type Row = R;
    fn estimate(&self, row: &R, _: f32) -> f32 {
        row.0.height
    }
    fn prepare(&self, row: &R, cx: &mut PrepareCx<'_>) -> Prepared {
        self.trace.record(Event::PrepareEntered(row.0.serial));
        self.gate.pass();
        self.selected.pass(row.0.serial, row.id(), &self.trace);
        assert_eq!(row.0.bytes.len(), 1024);
        self.ticks.fetch_add(1_000_000, Ordering::SeqCst);
        let height = row.0.height + row.0.extra;
        let _ = render::text(cx, &row.0.label, true);
        cx.builder
            .hit(Rect::new(0.0, 0.0, cx.width, height), row.id());
        self.trace.record(Event::Prepared {
            serial: row.0.serial,
            row: row.id(),
            width: cx.width.to_bits(),
        });
        Prepared {
            height,
            chunk: cx.builder.finish(Size::new(cx.width, height), cx.arena),
        }
    }
}
pub type InventorySurface = Surface<Rows, Prep>;
struct Inventory {
    surface: InventorySurface,
    owner: Rows,
    tail: Witness,
}
pub struct Batch {
    tag: Descriptor,
    inventories: [Inventory; 2],
    command: Option<CommandChunk>,
}
impl Batch {
    fn build(
        desc: Descriptor,
        pool: &Pool,
        prepare: &Arc<Prep>,
        controls: &Controls,
        trace: &Arc<Trace>,
        resources: &RenderResources,
    ) -> Self {
        let mut batch = Self {
            tag: desc,
            inventories: std::array::from_fn(|inventory| {
                let rows = (0..desc.rows)
                    .map(|id| {
                        R(Arc::new(Payload {
                            id: u64::from(id) + 1,
                            serial: desc.serial,
                            bytes: vec![b'x'; 1024],
                            label: format!(
                                "inventory {inventory} row {} revision {}",
                                id + 1,
                                desc.serial
                            ),
                            revision: u32::try_from(desc.serial)
                                .expect("bounded fixture revisions"),
                            height: f32::from_bits(desc.height),
                            extra: if id + 1 == desc.rows {
                                f32::from_bits(desc.measured_last_extra)
                            } else {
                                0.0
                            },
                            _tail: Witness::new(trace, Kind::Row, desc.serial, inventory),
                        }))
                    })
                    .collect();
                let root = Arc::new(Root {
                    rows,
                    reads: std::sync::atomic::AtomicU64::new(0),
                    _tail: Witness::new(trace, Kind::Root, desc.serial, inventory),
                });
                lock(&trace.roots).push(RootWitness {
                    serial: desc.serial,
                    inventory,
                    rows: root.rows.len(),
                    root: Arc::downgrade(&root),
                });
                let owner = Rows {
                    root,
                    fail_at: (desc.fault == Fault::During && inventory == 1)
                        .then_some(desc.rows as usize / 2),
                };
                Inventory {
                    surface: Surface::new(Arc::clone(prepare), pool),
                    owner,
                    tail: Witness::new(trace, Kind::Index, desc.serial, inventory),
                }
            }),
            command: None,
        };
        trace.record(Event::Started(desc.serial));
        controls.build.pass();
        assert_ne!(desc.fault, Fault::Before, "injected before fill failure");
        for inventory in &mut batch.inventories {
            let ticks = Arc::clone(&prepare.ticks);
            inventory.surface.set_clock(Arc::new(move || {
                Duration::from_nanos(ticks.load(Ordering::SeqCst))
            }));
            inventory
                .surface
                .fill(inventory.owner.clone(), [], f32::from_bits(desc.width));
        }
        assert_ne!(desc.fault, Fault::After, "injected after fill failure");
        batch.command = Some(CommandChunk::build(desc, resources, trace));
        batch
    }
}

// attachment, fault injection, credits and pool permission are independent facts
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
struct State {
    attached: bool,
    failed: bool,
    service_fault: bool,
    latest: Option<Descriptor>,
    last_submitted: u64,
    result: Option<Batch>,
    normal_return: Option<Batch>,
    normal_reserved: bool,
    close_return: Option<Batch>,
    pool_release: bool,
    bootstrap: Option<(Arc<Pool>, RenderResources)>,
}
struct Mailbox {
    state: Mutex<State>,
    changed: Condvar,
    trace: Arc<Trace>,
    dirty: AtomicBool,
    waker: Mutex<Option<ev_host::Waker>>,
}
impl Mailbox {
    fn notify(&self) {
        self.changed.notify_all();
    }
    fn wake_ui(&self) {
        self.dirty.store(true, Ordering::Release);
        let waker = lock(&self.waker).clone();
        if let Some(waker) = waker
            && catch_unwind(AssertUnwindSafe(|| waker.wake())).is_ok()
        {
            self.trace.record(Event::WakePosted);
        }
    }
}
#[derive(Clone)]
pub struct WakeHandle {
    shared: Arc<Mailbox>,
}
impl WakeHandle {
    pub fn wake(&self) {
        self.shared.wake_ui();
    }
    pub fn install(&self, waker: ev_host::Waker) {
        *lock(&self.shared.waker) = Some(waker);
    }
    pub fn take_dirty(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }
    pub async fn dirty(&self) {
        self.shared
            .trace
            .until(|_| self.shared.dirty.load(Ordering::Acquire))
            .await;
    }
    pub fn submit(&self, descriptor: Descriptor) {
        let mut state = lock(&self.shared.state);
        if state.attached && !state.failed && descriptor.serial > state.last_submitted {
            state.last_submitted = descriptor.serial;
            state.latest = Some(descriptor);
        }
        drop(state);
        self.shared.notify();
    }
}

#[derive(Default)]
struct SelectedPrepare {
    selected: Mutex<Option<(u64, u64)>>,
    forbidden: Mutex<Option<ThreadId>>,
    gate: Gate,
}
impl SelectedPrepare {
    fn pass(&self, serial: u64, row: u64, trace: &Trace) {
        if *lock(&self.selected) == Some((serial, row)) {
            assert_ne!(
                *lock(&self.forbidden),
                Some(thread::current().id()),
                "selected prepare must run on the owned Pool worker"
            );
            trace.record(Event::PrepareHeld(serial, row));
            self.gate.pass();
        }
    }
}
#[derive(Default)]
struct Controls {
    build: Arc<Gate>,
    retire: Arc<Gate>,
    prepare: Arc<Gate>,
    selected: Arc<SelectedPrepare>,
}

pub struct Page {
    shared: Arc<Mailbox>,
    live: Option<Batch>,
    retired_probes: (u64, u64),
}
impl Page {
    pub fn reset_probes(&mut self) {
        self.retired_probes = (0, 0);
        if let Some(batch) = self.live.as_ref() {
            for i in &batch.inventories {
                i.surface.reset_index_steps();
                i.owner.root.reads.store(0, Ordering::Relaxed);
            }
        }
    }
    pub fn probes(&self) -> (u64, u64) {
        self.live.as_ref().map_or(self.retired_probes, |b| {
            b.inventories
                .iter()
                .fold(self.retired_probes, |(steps, reads), i| {
                    (
                        steps + i.surface.index_steps(),
                        reads + i.owner.root.reads.load(Ordering::Relaxed),
                    )
                })
        })
    }
    pub fn surface(&mut self, at: usize) -> Option<&mut InventorySurface> {
        self.live.as_mut().map(|b| &mut b.inventories[at].surface)
    }
    pub fn command(&self) -> Option<&CommandChunk> {
        self.live.as_ref().and_then(|b| b.command.as_ref())
    }
    pub fn take(&self) -> Option<Acquired> {
        let mut state = lock(&self.shared.state);
        if !state.attached || state.failed || state.normal_reserved || state.normal_return.is_some()
        {
            return None;
        }
        let batch = state.result.take()?;
        state.normal_reserved = true;
        Some(Acquired {
            shared: Arc::clone(&self.shared),
            batch: Some(batch),
        })
    }
    pub fn tag(&self) -> Option<Descriptor> {
        self.live.as_ref().map(|b| b.tag)
    }
    #[allow(clippy::result_large_err)] // return the fixed batch guard without allocating on UI
    pub fn admit(&self, acquired: Acquired, expected: Descriptor) -> Result<Admitted, Acquired> {
        if !Arc::ptr_eq(&self.shared, &acquired.shared) || acquired.tag() != expected {
            return Err(acquired);
        }
        let allowed = {
            let state = lock(&self.shared.state);
            state.attached && !state.failed
        };
        if allowed {
            Ok(Admitted { acquired })
        } else {
            Err(acquired)
        }
    }
    #[allow(clippy::result_large_err)] // preserve the originating guard on a wrong-owner attempt
    pub fn commit_held(
        &mut self,
        mut admitted: Admitted,
        panic_after_first: bool,
    ) -> Result<Returned, Admitted> {
        if !Arc::ptr_eq(&self.shared, &admitted.acquired.shared) {
            return Err(admitted);
        }
        admitted.acquired.adopt(self, panic_after_first);
        Ok(Returned {
            _acquired: admitted.acquired,
        })
    }
    pub fn commit(&mut self, admitted: Admitted, panic_after_first: bool) -> bool {
        self.commit_held(admitted, panic_after_first).is_ok()
    }
    pub fn accept(
        &mut self,
        acquired: Acquired,
        expected: Descriptor,
        panic_after_first: bool,
    ) -> bool {
        match self.admit(acquired, expected) {
            Ok(admitted) => self.commit(admitted, panic_after_first),
            Err(_) => false,
        }
    }
    pub fn notice(&self) -> Option<&'static str> {
        lock(&self.shared.state)
            .failed
            .then_some("Inventory build failed; keeping the previous rows.")
    }
    pub fn schedule_prepare(&mut self) {
        self.live.as_mut().expect("live batch").inventories[0]
            .surface
            .layout(Rect::new(0.0, 0.0, 320.0, 96.0), Scale(2.0), Duration::ZERO);
    }
}
impl Drop for Page {
    fn drop(&mut self) {
        let mut state = lock(&self.shared.state);
        assert!(state.close_return.is_none());
        state.close_return = self.live.take();
        state.attached = false;
        state.latest = None;
        drop(state);
        self.shared.notify();
    }
}

pub struct Returned {
    _acquired: Acquired,
}

pub struct Admitted {
    acquired: Acquired,
}

pub struct Acquired {
    shared: Arc<Mailbox>,
    batch: Option<Batch>,
}
impl Acquired {
    pub fn tag(&self) -> Descriptor {
        self.batch.as_ref().expect("candidate").tag
    }
    fn adopt(&mut self, page: &mut Page, panic_after_first: bool) {
        assert!(
            Arc::ptr_eq(&self.shared, &page.shared),
            "candidate belongs to this owner"
        );
        for i in &self.batch.as_ref().expect("candidate").inventories {
            i.surface.reset_index_steps();
            i.owner.root.reads.store(0, Ordering::Relaxed);
        }
        if let Some(live) = &mut page.live {
            let next = self.batch.as_mut().expect("candidate");
            let old_tag = live.tag;
            for (at, (live, next)) in live
                .inventories
                .iter_mut()
                .zip(&mut next.inventories)
                .enumerate()
            {
                live.surface.adopt(
                    &mut next.surface,
                    &[Change {
                        old: 0..live.owner.len(),
                        new: 0..next.owner.len(),
                    }],
                );
                // queries on the old index leave with R0; count them too.
                page.retired_probes.0 += next.surface.index_steps();
                page.retired_probes.1 += live.owner.root.reads.load(Ordering::Relaxed);
                std::mem::swap(&mut live.owner, &mut next.owner);
                std::mem::swap(&mut live.tail, &mut next.tail);
                assert!(
                    !(panic_after_first && at == 0),
                    "injected partial adoption failure"
                );
            }
            live.tag = next.tag;
            next.tag = old_tag;
            std::mem::swap(&mut live.command, &mut next.command);
        } else {
            page.live = self.batch.take();
        }
    }
}
impl Drop for Acquired {
    fn drop(&mut self) {
        let mut state = lock(&self.shared.state);
        assert!(state.normal_reserved && state.normal_return.is_none());
        state.normal_return = self.batch.take();
        state.normal_reserved = false;
        drop(state);
        self.shared.notify();
    }
}

// the last field runs only after the Arc<Pool>'s actual Drop/join returned
struct PoolLease {
    pool: Arc<Pool>,
    _tail: Witness,
}
struct Owner {
    shared: Arc<Mailbox>,
    controls: Arc<Controls>,
    pool: Option<PoolLease>,
    base: Option<[Rows; 2]>,
    closed: bool,
}
impl Owner {
    fn run(&mut self) {
        let resources = RenderResources::new();
        let ready = Arc::downgrade(&self.shared);
        let pool = Arc::new(Pool::new(
            1,
            resources.shaper.clone(),
            resources.atlas.clone(),
            resources.arena.clone(),
            Arc::new(move || {
                if let Some(shared) = ready.upgrade() {
                    shared.wake_ui();
                    shared.trace.record(Event::PoolReady);
                }
            }),
        ));
        *lock(&self.shared.trace.pool) = Arc::downgrade(&pool);
        self.pool = Some(PoolLease {
            pool: Arc::clone(&pool),
            _tail: Witness::new(&self.shared.trace, Kind::Pool, 0, 0),
        });
        lock(&self.shared.state).bootstrap = Some((pool, resources.clone()));
        self.shared
            .trace
            .record(Event::Ready(thread::current().id()));
        let prepare = Arc::new(Prep {
            trace: Arc::clone(&self.shared.trace),
            gate: Arc::clone(&self.controls.prepare),
            selected: Arc::clone(&self.controls.selected),
            ticks: Arc::clone(&resources.ticks),
        });
        loop {
            let mut state = lock(&self.shared.state);
            if state.service_fault {
                state.service_fault = false;
                drop(state);
                panic!("injected service failure");
            }
            if !state.attached {
                return;
            }
            let returns = state.normal_return.is_some() || state.close_return.is_some();
            if returns {
                drop(state);
                self.drain_returns();
                continue;
            }
            if let Some(desc) = state.latest.take() {
                drop(state);
                let built = Batch::build(
                    desc,
                    &self.pool.as_ref().expect("pool lease").pool,
                    &prepare,
                    &self.controls,
                    &self.shared.trace,
                    &resources,
                );
                self.base = Some(built.inventories.each_ref().map(|i| i.owner.clone()));
                let mut state = lock(&self.shared.state);
                if state.attached {
                    let old = state.result.replace(built);
                    drop(state);
                    drop(old);
                    self.shared.wake_ui();
                    // result() also fences this publication's startup wake.
                    self.shared.trace.record(Event::Published(desc.serial));
                } else {
                    drop(state);
                    drop(built);
                }
                continue;
            }
            state = self
                .shared
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drop(state);
        }
    }
    fn drain_returns(&self) {
        self.shared.trace.record(Event::RetireEntered);
        self.controls.retire.pass();
        let (normal, close) = {
            let mut state = lock(&self.shared.state);
            (state.normal_return.take(), state.close_return.take())
        };
        drop((normal, close));
        self.shared.trace.record(Event::CreditAvailable);
        self.shared.notify();
        self.shared.wake_ui();
    }
    fn finish(&mut self) {
        if self.closed {
            return;
        }
        self.base = None;
        let mut reported_reserved = false;
        let mut reported_drained = false;
        loop {
            let mut state = lock(&self.shared.state);
            state.latest = None;
            let result = state.result.take();
            let bootstrap = state.bootstrap.take();
            let returns = state.normal_return.is_some() || state.close_return.is_some();
            if result.is_some() || bootstrap.is_some() || returns {
                drop(state);
                drop((result, bootstrap));
                if returns {
                    self.drain_returns();
                }
                continue;
            }
            // a reserved empty slot still has an acquired owner outside Page
            let drained = !state.attached && !state.normal_reserved;
            if drained {
                drop(state);
                if !reported_drained {
                    self.shared.trace.record(Event::IndicesDrained);
                    reported_drained = true;
                }
                let mut state = lock(&self.shared.state);
                if state.pool_release {
                    drop(state);
                    if let Some(lease) = self.pool.take() {
                        self.shared.trace.record(Event::PoolDropStarting {
                            strong: Arc::strong_count(&lease.pool),
                            thread: thread::current().id(),
                        });
                        drop(lease);
                    }
                    self.closed = true;
                    self.shared.trace.record(Event::Closed);
                    return;
                }
                state = self
                    .shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                drop(state);
            } else if state.normal_reserved && !reported_reserved {
                drop(state);
                reported_reserved = true;
                self.shared.trace.record(Event::WaitingReserved);
            } else {
                state = self
                    .shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                drop(state);
            }
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.finish();
    }
}

pub struct Harness {
    shared: Arc<Mailbox>,
    controls: Arc<Controls>,
    pub trace: Arc<Trace>,
    pool: Option<Arc<Pool>>,
    resources: Option<RenderResources>,
    finished: bool,
    issued_page: bool,
}
impl Harness {
    pub async fn start() -> (Self, Page) {
        match Self::start_inner(false).await {
            Ok(pair) => pair,
            Err(trace) => panic!("proof owner bootstrap failed: {:?}", trace.events()),
        }
    }
    pub async fn refused_start() -> Arc<Trace> {
        match Self::start_inner(true).await {
            Err(trace) => trace,
            Ok(_) => panic!("spawn refusal accepted"),
        }
    }
    async fn start_inner(refuse: bool) -> Result<(Self, Page), Arc<Trace>> {
        let trace = Arc::new(Trace::default());
        let shared = Arc::new(Mailbox {
            state: Mutex::new(State {
                attached: true,
                ..State::default()
            }),
            changed: Condvar::new(),
            trace: Arc::clone(&trace),
            dirty: AtomicBool::new(false),
            waker: Mutex::new(None),
        });
        let controls = Arc::new(Controls::default());
        // the partial handle also owns startup unwind/cancellation cleanup
        let mut harness = Self {
            shared: Arc::clone(&shared),
            controls: Arc::clone(&controls),
            trace: Arc::clone(&trace),
            pool: None,
            resources: None,
            finished: false,
            issued_page: false,
        };
        let worker_shared = Arc::clone(&shared);
        let worker_controls = Arc::clone(&controls);
        let spawned = if refuse {
            Err(std::io::Error::other(
                "injected spawn refusal before heavy construction",
            ))
        } else {
            thread::Builder::new()
                .name("machine-proof-owner".into())
                .spawn(move || {
                    let mut owner = Owner {
                        shared: worker_shared,
                        controls: worker_controls,
                        pool: None,
                        base: None,
                        closed: false,
                    };
                    if catch_unwind(AssertUnwindSafe(|| owner.run())).is_err() {
                        let ready = owner
                            .shared
                            .trace
                            .events()
                            .iter()
                            .any(|e| matches!(e, Event::Ready(_)));
                        let mut state = lock(&owner.shared.state);
                        state.failed = true;
                        if !ready {
                            state.attached = false;
                            state.pool_release = true;
                        }
                        drop(state);
                        owner.shared.trace.record(Event::Failed);
                        owner.shared.wake_ui();
                    }
                    owner.finish();
                })
                .map(drop)
        };
        if spawned.is_err() {
            trace.record(Event::Failed);
            return Err(trace);
        }
        trace
            .until(|events| {
                events.contains(&Event::Failed)
                    || events.iter().any(|e| matches!(e, Event::Ready(_)))
            })
            .await;
        if !trace.events().iter().any(|e| matches!(e, Event::Ready(_))) {
            trace.event(Event::Closed).await;
            return Err(trace);
        }
        let (pool, resources) = lock(&shared.state)
            .bootstrap
            .take()
            .expect("ready pool lease");
        harness.pool = Some(pool);
        harness.resources = Some(resources);
        harness.issued_page = true;
        Ok((
            harness,
            Page {
                shared,
                live: None,
                retired_probes: (0, 0),
            },
        ))
    }
    pub fn wake_handle(&self) -> WakeHandle {
        WakeHandle {
            shared: Arc::clone(&self.shared),
        }
    }
    pub fn submit(&self, descriptor: Descriptor) {
        self.wake_handle().submit(descriptor);
    }
    pub fn resources(&self) -> RenderResources {
        self.resources.as_ref().expect("renderer resources").clone()
    }
    pub fn normal_slot_available(&self) -> bool {
        let state = lock(&self.shared.state);
        !state.normal_reserved && state.normal_return.is_none()
    }
    pub fn hold_selected(&self, serial: u64, row: u64) {
        self.controls.selected.gate.hold();
        *lock(&self.controls.selected.selected) = Some((serial, row));
        *lock(&self.controls.selected.forbidden) = Some(thread::current().id());
    }
    pub fn release_selected(&self) {
        self.controls.selected.gate.release();
    }
    pub fn hold_build(&self) {
        self.controls.build.hold();
    }
    pub fn release_build(&self) {
        self.controls.build.release();
    }
    pub fn hold_retire(&self) {
        self.controls.retire.hold();
    }
    pub fn release_retire(&self) {
        self.controls.retire.release();
    }
    pub fn hold_prepare(&self) {
        self.controls.prepare.hold();
    }
    pub fn release_prepare(&self) {
        self.controls.prepare.release();
    }
    pub fn fail_service(&self) {
        lock(&self.shared.state).service_fault = true;
        self.shared.notify();
    }
    pub async fn result(&self, serial: u64) {
        self.trace.event(Event::Published(serial)).await;
    }
    pub async fn finish(&mut self) {
        self.trace.event(Event::IndicesDrained).await;
        assert!(self.trace.roots_gone());
        assert_eq!(
            Arc::strong_count(self.pool.as_ref().expect("harness pool")),
            2,
            "all harness Pool references accounted for"
        );
        // owner still holds its lease while ALL harness strong refs leave
        drop(self.pool.take());
        lock(&self.shared.state).pool_release = true;
        self.shared.notify();
        self.trace.event(Event::Closed).await;
        self.trace.assert_pool_closed();
        self.finished = true;
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        if !self.finished {
            self.trace.record(Event::EmergencyCleanup);
            self.controls.build.release();
            self.controls.retire.release();
            self.controls.prepare.release();
            self.controls.selected.gate.release();
            drop(self.pool.take());
            let mut state = lock(&self.shared.state);
            state.pool_release = true;
            if !self.issued_page {
                state.attached = false;
            }
            drop(state);
            self.shared.notify();
        }
    }
}
