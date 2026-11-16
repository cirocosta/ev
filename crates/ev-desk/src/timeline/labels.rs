//! The Timeline's span, axis and range glyph chunks. One runtime owner
//! keeps one cancellable blocking job and the latest complete visible set.
//! A weak coalesced hint carries no glyph payload through the Inbox.
//!
//! Admission precedes cache eviction, with at most [`CAP`] current keys.
//! Cache hits and pending entries reuse their Arc keys. Available glyphs
//! cannot advance the clock until the exact current set actually painted.
//! Hide closes posting immediately; its receipt follows the actual join.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::Paint;
use ev_draw::geom::{Point, Scale, Size};
use ev_draw::text::{Lines, Shaper, TextStyle, shape};
use ev_host::Waker;
use ev_live::Hub;
use rustc_hash::FxHashMap;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::text::run;
use crate::theme::{Styles, role};
use crate::wiring::Inbox;

mod owner;
#[cfg(feature = "probe")]
pub(crate) mod probe;
mod protocol;
pub use owner::Hint;
use owner::{Answer, Intent, Shared, Words};
use protocol::{Admission, Exclusions, Identity, Readiness, Stable};

/// the most texts admitted for one paint and retained in the cache.
pub const CAP: usize = 4096;

/// How a text is drawn.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Look {
    /// A span's label: caption in the second ink.
    Span,
    /// A tick, a break, a lane's heading: caption in the faint ink.
    Faint,
    /// The header's range: the label role in the second ink.
    Range,
}

impl Look {
    fn tag(self) -> char {
        match self {
            Look::Span => 's',
            Look::Faint => 'f',
            Look::Range => 'r',
        }
    }

    fn of(tag: char) -> Option<Look> {
        Some(match tag {
            's' => Look::Span,
            'f' => Look::Faint,
            'r' => Look::Range,
            _ => return None,
        })
    }
}

/// A built text.
pub struct Label {
    pub chunk: Chunk,
    /// Its width and height, in points.
    pub size: Size,
}

/// only draw resources and the posting endpoint, never a Hub or view owner.
struct Kit {
    shaper: Arc<dyn Shaper>,
    atlas: Atlas,
    arena: Arena,
    looks: [TextStyle; 3],
    inbox: Arc<Inbox>,
    waker: Waker,
}

/// scalar Chart state; comparing it never reads session history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChartBasis {
    pub generation: u64,
    pub from: u64,
    pub to: u64,
    pub scroll: u32,
    pub width: u32,
    pub height: u32,
}

static NEXT_OWNER: AtomicU64 = AtomicU64::new(0);

/// the adopted cache, complete current key set and owned service controller.
pub struct Labels {
    map: FxHashMap<Arc<str>, Option<Label>>,
    key: String,
    admission: Admission,
    readiness: Readiness,
    shared: Arc<Shared>,
    asked: watch::Sender<Intent>,
    atlas: Atlas,
    atlas_epoch: u64,
    scale: f32,
    owner: u64,
    ownership: u64,
    cache_epoch: u64,
    active: bool,
    basis: Option<ChartBasis>,
    presentation: u64,
    now: i64,
    sent: Option<Identity>,
    ticket: u64,
    exclusions: Exclusions,
    flushed: bool,
    failed: bool,
    pub(crate) counts: (u64, u64),
}

impl Drop for Labels {
    fn drop(&mut self) {
        self.shared.admit(false, None);
        self.shared.cancel.cancel();
        self.shared.tasks.close();
    }
}

impl Labels {
    pub fn new(hub: &Hub, cx: &ev_ui::Context, styles: &Styles, inbox: Arc<Inbox>) -> Self {
        let tone = |style: TextStyle, slot: u8| TextStyle {
            paint: Paint::indexed(slot),
            ..style
        };
        let kit = Kit {
            shaper: Arc::clone(&cx.shaper),
            atlas: cx.atlas.clone(),
            arena: cx.arena.clone(),
            looks: [
                tone(styles.caption, role::TEXT_2),
                tone(styles.caption, role::TEXT_3),
                tone(styles.label, role::TEXT_2),
            ],
            inbox,
            waker: cx.waker.clone(),
        };
        let shared = Shared::new();
        let worker = Arc::clone(&shared);
        let tasks = shared.tasks.clone();
        let (asked, received) = watch::channel(Intent::inactive(0));
        // the factory creates the whole-future witness synchronously, before
        // Drop can close/wait for the private tracker. it retains no Hub.
        hub.spawn_owned(move |root| {
            worker.root(root.clone());
            tasks.track_future(owner::run(kit, worker, received, root))
        });
        Self {
            map: FxHashMap::default(),
            key: String::with_capacity(128),
            admission: Admission::new(CAP),
            readiness: Readiness::default(),
            shared,
            asked,
            atlas: cx.atlas.clone(),
            atlas_epoch: cx.atlas.epoch(),
            scale: cx.scale,
            owner: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            ownership: 0,
            cache_epoch: 0,
            active: false,
            basis: None,
            presentation: 0,
            now: 0,
            sent: None,
            ticket: 0,
            exclusions: Exclusions::default(),
            flushed: false,
            failed: false,
            counts: (0, 0),
        }
    }

    pub fn set_active(&mut self, active: bool) {
        if self.active != active {
            self.active = active;
            self.ownership += 1;
            self.readiness.invalidate();
            self.flushed = false;
            self.sent = None;
            self.shared.admit(active, None);
            self.asked
                .send_replace(Intent::waiting(self.ownership, active));
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        if scale.to_bits() != self.scale.to_bits() {
            self.scale = scale;
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.cache_epoch += 1;
        self.sent = None;
        self.flushed = false;
        self.failed = false;
        self.readiness.invalidate();
        self.shared.admit(self.active, None);
        self.asked
            .send_replace(Intent::waiting(self.ownership, self.active));
    }

    fn refresh_atlas(&mut self) {
        let actual = self.atlas.epoch();
        if self.atlas_epoch != actual {
            self.atlas_epoch = actual;
            self.clear();
        }
    }

    fn stable(&self) -> Stable {
        Stable {
            owner: self.owner,
            ownership: self.ownership,
            cache: self.cache_epoch,
            scale: self.scale.to_bits(),
            atlas: self.atlas_epoch,
            presentation: self.presentation,
            as_of: self.now,
        }
    }

    /// declaration observes time; only an earlier completed ready paint
    /// grants permission to admit it. A Ready mail receipt cannot grant it.
    pub fn prepare_clock(&mut self, basis: ChartBasis, observed: i64, running: bool) -> i64 {
        self.refresh_atlas();
        self.drain();
        self.set_basis(basis);
        if self.now == 0 || (running && observed > self.now && self.settled()) {
            #[cfg(feature = "probe")]
            if self.now != 0 {
                self.shared.probe.update(|work| work.clock_admissions += 1);
            }
            self.now = observed;
            self.readiness.unpainted();
        }
        self.now
    }

    pub fn set_basis(&mut self, basis: ChartBasis) {
        if self.basis != Some(basis) {
            self.basis = Some(basis);
            self.presentation += 1;
            self.readiness.unpainted();
        }
    }

    fn drain(&mut self) {
        let Some(answer) = self.shared.take() else {
            return;
        };
        match answer {
            Answer::Built(identity, labels) => {
                debug_assert_eq!(Some(identity), self.sent);
                for (key, label) in labels {
                    if let Some(slot) = self.map.get_mut(&key) {
                        *slot = Some(label);
                        self.counts.1 += 1;
                    }
                }
                if self.usable() {
                    self.readiness
                        .ready(self.stable(), identity.ticket, self.exclusions);
                }
            }
            Answer::AtlasChanged(_) => self.refresh_atlas(),
            Answer::Failed(_) => {
                self.failed = true;
                #[cfg(feature = "probe")]
                self.shared.probe.update(|work| work.failed = true);
            }
        }
    }

    pub fn begin_paint(&mut self) {
        self.refresh_atlas();
        self.admission.begin();
        self.readiness.begin(self.stable());
        #[cfg(feature = "probe")]
        self.shared.probe.update(|work| work.range.clear());
    }

    pub fn paint_position(&mut self, from: f64, to: f64, scroll: f32) {
        if let Some(basis) = self.basis {
            self.set_basis(ChartBasis {
                from: from.to_bits(),
                to: to.to_bits(),
                scroll: scroll.to_bits(),
                ..basis
            });
        }
    }

    pub fn abort_paint(&mut self) {
        self.readiness.unpainted();
    }

    /// record hits and pending entries alike, reusing their existing Arc key.
    pub fn get(&mut self, look: Look, text: &str) -> Option<&Label> {
        self.key.clear();
        self.key.push(look.tag());
        self.key.push_str(text);
        let entry = self.map.get_key_value(self.key.as_str());
        let usable = entry
            .and_then(|(_, label)| label.as_ref())
            .is_some_and(|label| !label.chunk.is_stale(&self.atlas));
        self.admission
            .record(look, &self.key, entry.map(|(key, _)| key), usable);
        usable
            .then(|| self.map.get(self.key.as_str()).and_then(Option::as_ref))
            .flatten()
    }

    fn usable(&self) -> bool {
        self.atlas.epoch() == self.atlas_epoch
            && self.admission.keys().iter().all(|key| {
                self.map
                    .get(key)
                    .and_then(Option::as_ref)
                    .is_some_and(|label| !label.chunk.is_stale(&self.atlas))
            })
    }

    pub fn settled(&self) -> bool {
        self.active
            && self.flushed
            && !self.failed
            && self.atlas.epoch() == self.atlas_epoch
            && self
                .readiness
                .settled(self.stable(), self.ticket, self.exclusions)
    }

    /// finalize complete admission before cache insertion or eviction. The
    /// finally admitted keys, rather than historical None entries, own readiness.
    pub fn flush(&mut self) {
        self.refresh_atlas();
        let flushed = self.admission.finish();
        self.ticket = flushed.ticket;
        self.exclusions = flushed.exclusions;
        let identity = self.stable().glyphs(self.ticket);
        if self.active && (flushed.changed || self.sent != Some(identity)) {
            self.map
                .retain(|key, label| label.is_some() || self.admission.contains(key));
            let additions = self
                .admission
                .keys()
                .iter()
                .filter(|key| !self.map.contains_key(*key))
                .count();
            if self.map.len() + additions > CAP {
                self.map.retain(|key, _| self.admission.contains(key));
            }
            for key in self.admission.keys() {
                let slot = self.map.entry(Arc::clone(key)).or_default();
                if slot
                    .as_ref()
                    .is_some_and(|label| label.chunk.is_stale(&self.atlas))
                {
                    *slot = None;
                }
            }
            let words = (!self.usable()).then(|| {
                let missing: Arc<[Arc<str>]> = self
                    .admission
                    .keys()
                    .iter()
                    .filter(|key| self.map.get(*key).is_some_and(Option::is_none))
                    .cloned()
                    .collect();
                self.counts.0 += missing.len() as u64;
                Words {
                    keys: self.admission.shared_keys(),
                    missing,
                }
            });
            self.shared.admit(true, Some(identity));
            self.sent = Some(identity);
            self.failed = false;
            self.asked.send_replace(Intent {
                epoch: self.ownership,
                active: true,
                identity: Some(identity),
                words,
            });
        }
        self.flushed = true;
        if flushed.usable && self.usable() {
            self.readiness
                .ready(self.stable(), self.ticket, self.exclusions);
        }
        self.readiness.finish(self.stable(), flushed);
        #[cfg(feature = "probe")]
        self.shared.probe.update(|work| {
            work.admitted = self.admission.keys().len();
            work.excluded_keys = flushed.exclusions.tracked_keys;
            work.overflow_occurrences = flushed.exclusions.overflow_occurrences;
            work.painted_ticket = self.settled().then_some(self.ticket);
            work.painted_as_of = self.now;
            work.painted_window = work
                .painted_ticket
                .and(self.basis.map(|basis| (basis.from, basis.to, basis.scroll)));
            work.range.ticket = self.ticket;
            work.failed = self.failed;
        });
    }

    #[cfg(feature = "probe")]
    pub fn range_painted(&self, words: &str) {
        self.shared
            .probe
            .update(|work| work.range.record(words, self.now));
    }

    #[cfg(feature = "probe")]
    pub fn clock_deadline(&self) {
        self.shared.probe.update(|work| work.clock_deadlines += 1);
    }

    #[cfg(feature = "probe")]
    pub fn probe(&self) -> probe::LabelsProbe {
        probe::LabelsProbe(Arc::clone(&self.shared))
    }

    #[cfg(feature = "probe")]
    pub fn ownership(&self) -> u64 {
        self.ownership
    }

    #[cfg(feature = "probe")]
    pub fn set_witness(&self) -> (u64, std::sync::Weak<[Arc<str>]>) {
        (self.ticket, self.admission.witness())
    }

    #[cfg(feature = "probe")]
    pub fn failed(&self) -> bool {
        self.failed
    }
}

#[cfg(test)]
mod cache_tests;

fn build(
    kit: &Kit,
    intent: &Intent,
    stop: &CancellationToken,
    root: &CancellationToken,
    #[cfg(feature = "probe")] service: &Shared,
) -> Option<Answer> {
    let identity = intent.identity.expect("active glyph request");
    let words = intent.words.as_ref().expect("a missing-key job");
    debug_assert!(words.keys.len() <= CAP && words.missing.len() <= words.keys.len());
    let mut builder = ChunkBuilder::new();
    let mut labels = Vec::with_capacity(words.missing.len());
    if kit.atlas.epoch() != identity.atlas {
        return Some(Answer::AtlasChanged(identity));
    }
    for key in &*words.missing {
        if stop.is_cancelled() || root.is_cancelled() {
            break;
        }
        let mut chars = key.chars();
        let Some(look) = chars.next().and_then(Look::of) else {
            continue;
        };
        #[cfg(feature = "probe")]
        {
            service
                .probe
                .section(probe::Phase::BeforeShape, Some(look), stop, root);
            service
                .probe
                .section(probe::Phase::Native, Some(look), stop, root);
        }
        if stop.is_cancelled() || root.is_cancelled() {
            break;
        }
        let text = chars.as_str();
        let style = kit.looks[match look {
            Look::Span => 0,
            Look::Faint => 1,
            Look::Range => 2,
        }];
        let shaped = Arc::new(shape(&*kit.shaper, text, &[run(text, style)]));
        let mut lines = Lines::default();
        shaped.wrap(None, &mut lines);
        let size = lines.size;
        if stop.is_cancelled() || root.is_cancelled() {
            break;
        }
        builder.text(
            Point::default(),
            &shaped,
            &Arc::new(lines),
            &*kit.shaper,
            &kit.atlas,
            Scale(f32::from_bits(identity.scale)),
        );
        let chunk = builder.finish(size, &kit.arena);
        labels.push((Arc::clone(key), Label { chunk, size }));
    }
    #[cfg(feature = "probe")]
    service.probe.section(probe::Phase::Built, None, stop, root);
    if stop.is_cancelled() || root.is_cancelled() {
        #[cfg(feature = "probe")]
        service.probe.section(probe::Phase::Drop, None, stop, root);
        drop(labels);
        return None;
    }
    let same_atlas = kit.atlas.epoch() == identity.atlas
        && labels.iter().all(|(_, label)| {
            label
                .chunk
                .atlas_epoch()
                .is_none_or(|epoch| epoch == identity.atlas)
        });
    if !same_atlas {
        drop(labels);
        return Some(Answer::AtlasChanged(identity));
    }
    #[cfg(feature = "probe")]
    service.probe.section(probe::Phase::Post, None, stop, root);
    Some(Answer::Built(identity, labels))
}
