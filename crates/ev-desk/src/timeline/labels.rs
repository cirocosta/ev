//! The Timeline's words as glyph chunks: span labels, tick labels, break
//! captions and the header's range. A chunk is built once for a text and
//! a style, off the UI thread, by a worker the view starts with its first
//! ask, and kept by the text: a pan moves a chunk by its slot and builds
//! nothing, and a frame over words already built allocates nothing.
//!
//! A text not built yet is asked for and drawn from the frame its answer
//! arrives (the window's mail). Answers carry the epoch they were asked
//! at; clearing the cache (a scale change, the cap, an atlas that started
//! over) starts a new epoch, and an older answer is dropped. The cache
//! holds at most [`CAP`] texts and starts over past it.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::Paint;
use ev_draw::geom::{Point, Scale, Size};
use ev_draw::text::{Lines, Shaper, TextStyle, shape};
use ev_host::Waker;
use ev_live::SessionKey;
use rustc_hash::FxHashMap;

use crate::text::run;
use crate::theme::{Styles, role};
use crate::wiring::{Inbox, Mail};

/// The most texts the cache keeps before it starts over.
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

/// The texts the worker built, for the view of `session`, at `epoch`.
pub struct Built {
    pub session: SessionKey,
    pub epoch: u64,
    pub labels: Vec<(Box<str>, Label)>,
}

impl std::fmt::Debug for Built {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Built")
            .field("session", &self.session)
            .field("epoch", &self.epoch)
            .field("labels", &self.labels.len())
            .finish()
    }
}

/// Two answers are the same when they carry the same texts for the same
/// view and epoch.
impl PartialEq for Built {
    fn eq(&self, other: &Self) -> bool {
        self.session == other.session
            && self.epoch == other.epoch
            && self.labels.len() == other.labels.len()
            && self
                .labels
                .iter()
                .zip(&other.labels)
                .all(|(a, b)| a.0 == b.0)
    }
}

/// What the worker needs.
struct Kit {
    shaper: Arc<dyn Shaper>,
    atlas: Atlas,
    arena: Arena,
    looks: [TextStyle; 3],
    inbox: Arc<Inbox>,
    waker: Waker,
    session: SessionKey,
}

/// What the view asks of its worker.
struct Job {
    epoch: u64,
    scale: f32,
    keys: Vec<Box<str>>,
}

/// The cache of a view's words and the line to its worker.
pub struct Labels {
    map: FxHashMap<Box<str>, Option<Label>>,
    /// The key being looked up: the look's tag, then the text.
    key: String,
    asked: Vec<Box<str>>,
    jobs: Option<Sender<Job>>,
    kit: Option<Kit>,
    atlas: Atlas,
    scale: f32,
    epoch: u64,
    /// How many texts were asked for and how many arrived: a test's
    /// barrier and a pose's wait.
    pub(crate) counts: (u64, u64),
}

impl Labels {
    pub fn new(
        cx: &ev_ui::Context,
        styles: &Styles,
        session: SessionKey,
        inbox: Arc<Inbox>,
    ) -> Self {
        let tone = |style: TextStyle, slot: u8| TextStyle {
            paint: Paint::indexed(slot),
            ..style
        };
        Self {
            map: FxHashMap::default(),
            key: String::with_capacity(128),
            asked: Vec::new(),
            jobs: None,
            kit: Some(Kit {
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
                session,
            }),
            atlas: cx.atlas.clone(),
            scale: cx.scale,
            epoch: 0,
            counts: (0, 0),
        }
    }

    /// Draws at device scale `scale` from now on: what was built for
    /// another is dropped.
    pub fn set_scale(&mut self, scale: f32) {
        if (scale - self.scale).abs() > f32::EPSILON {
            self.scale = scale;
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.asked.clear();
        self.epoch += 1;
    }

    /// The built `text` in `look`, or none yet: a text not asked for is
    /// asked for, and sent with the others at [`Labels::flush`].
    pub fn get(&mut self, look: Look, text: &str) -> Option<&Label> {
        self.key.clear();
        self.key.push(look.tag());
        self.key.push_str(text);
        let stale = match self.map.get(self.key.as_str()) {
            Some(Some(label)) => label.chunk.is_stale(&self.atlas),
            Some(None) => return None,
            None => true,
        };
        if stale {
            if self.map.len() >= CAP {
                self.clear();
            }
            let key: Box<str> = self.key.as_str().into();
            self.map.insert(key.clone(), None);
            self.asked.push(key);
            self.counts.0 += 1;
            return None;
        }
        self.map.get(self.key.as_str()).and_then(Option::as_ref)
    }

    /// Whether every text asked for has arrived.
    pub fn settled(&self) -> bool {
        self.asked.is_empty() && self.map.values().all(Option::is_some)
    }

    /// Sends what this frame asked for to the worker, starting it first.
    pub fn flush(&mut self) {
        if self.asked.is_empty() {
            return;
        }
        if self.jobs.is_none()
            && let Some(kit) = self.kit.take()
        {
            let (tx, rx) = channel();
            let spawned = std::thread::Builder::new()
                .name("timeline-labels".into())
                .spawn(move || work(&kit, &rx));
            if spawned.is_ok() {
                self.jobs = Some(tx);
            }
        }
        let Some(jobs) = &self.jobs else { return };
        let job = Job {
            epoch: self.epoch,
            scale: self.scale,
            keys: std::mem::take(&mut self.asked),
        };
        // a worker that is gone answers nothing: the texts stay asked
        let _ = jobs.send(job);
    }

    /// Takes what the worker built; an answer of an older epoch is
    /// dropped.
    pub fn adopt(&mut self, built: Arc<Built>) {
        if built.epoch != self.epoch {
            return;
        }
        // the mail is the answer's only holder
        let Ok(built) = Arc::try_unwrap(built) else {
            return;
        };
        for (key, label) in built.labels {
            self.counts.1 += 1;
            if let Some(slot) = self.map.get_mut(&key) {
                *slot = Some(label);
            }
        }
    }
}

/// The worker: builds each text it is asked for until the view goes.
fn work(kit: &Kit, jobs: &Receiver<Job>) {
    let mut builder = ChunkBuilder::new();
    while let Ok(job) = jobs.recv() {
        let mut labels = Vec::with_capacity(job.keys.len());
        for key in job.keys {
            let mut chars = key.chars();
            let Some(look) = chars.next().and_then(Look::of) else {
                continue;
            };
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
            builder.text(
                Point::default(),
                &shaped,
                &Arc::new(lines),
                &*kit.shaper,
                &kit.atlas,
                Scale(job.scale),
            );
            let chunk = builder.finish(size, &kit.arena);
            labels.push((key, Label { chunk, size }));
        }
        kit.inbox.push(
            Mail::TimelineLabels(Arc::new(Built {
                session: kit.session.clone(),
                epoch: job.epoch,
                labels,
            })),
            &kit.waker,
        );
    }
}
