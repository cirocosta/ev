//! A single coalescing parser worker. The UI never waits for grammar work.

use std::{
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use ev_gui::Context;

use super::{
    FileEditor,
    syntax::{Edit, Engine, Language, Outcome, Span},
};

const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_EDITS: usize = 64;

pub(super) struct Change {
    pub range: Range<usize>,
    pub inserted: String,
}

#[derive(Default)]
pub(super) struct Changes {
    edits: Vec<Change>,
    bytes: usize,
    reset: bool,
}

impl Changes {
    pub fn push(&mut self, range: Range<usize>, inserted: &str) {
        if self.reset {
            return;
        }
        self.bytes += inserted.len();
        if self.edits.len() == MAX_EDITS || self.bytes > MAX_FILE {
            self.edits.clear();
            self.reset = true;
        } else {
            self.edits.push(Change {
                range,
                inserted: inserted.into(),
            });
        }
    }
}

struct Work {
    source: Option<String>,
    edits: Vec<Change>,
    revision: u64,
    range: Range<usize>,
}

struct Shared {
    pending: Mutex<Option<Work>>,
    stop: Arc<AtomicBool>,
}

struct Worker {
    shared: Arc<Shared>,
    wake: mpsc::SyncSender<()>,
    results: async_channel::Receiver<ResultSet>,
}

#[derive(Default)]
struct ResultSet {
    revision: u64,
    range: Range<usize>,
    spans: Vec<Span>,
    #[cfg(feature = "perf")]
    sample: Option<crate::bench::Sample>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        let _ = self.wake.try_send(());
    }
}

impl Worker {
    fn start(language: Language) -> Option<Self> {
        let shared = Arc::new(Shared {
            pending: Mutex::new(None),
            stop: Arc::new(AtomicBool::new(false)),
        });
        let (wake, receiver) = mpsc::sync_channel(1);
        let (tx, results) = async_channel::bounded(1);
        let work = shared.clone();
        std::thread::Builder::new()
            .name("ev-syntax".into())
            .spawn(move || {
                let mut engine: Option<Engine> = None;
                while receiver.recv().is_ok() && !work.stop.load(Ordering::Relaxed) {
                    let pending = work.pending.lock().unwrap().take();
                    let Some(pending) = pending else {
                        continue;
                    };
                    #[cfg(feature = "perf")]
                    let timer = crate::bench::Timer::start();
                    let spans = process(&mut engine, &pending, language, &work.stop);
                    #[cfg(feature = "perf")]
                    let sample = Some(timer.stop());
                    if work.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let _ = tx.force_send(ResultSet {
                        revision: pending.revision,
                        range: pending.range,
                        spans,
                        #[cfg(feature = "perf")]
                        sample,
                    });
                }
            })
            .ok()?;
        Some(Self {
            shared,
            wake,
            results,
        })
    }

    fn submit(&self, mut work: Work, text: &str) {
        let mut pending = self.shared.pending.lock().unwrap();
        if let Some(previous) = pending.take() {
            work = merge(previous, work, text);
        }
        *pending = Some(work);
        drop(pending);
        let _ = self.wake.try_send(());
    }
}

// cancellation ends this generation, so partially replayed edits are never reused.
fn process(
    engine: &mut Option<Engine>,
    pending: &Work,
    language: Language,
    cancel: &Arc<AtomicBool>,
) -> Vec<Span> {
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    if let Some(source) = &pending.source {
        *engine = Engine::new_with_cancel(source.clone(), language, cancel.clone()).ok();
    }
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let Some(engine) = engine.as_mut() else {
        // initialization failure is a completed plain-text result, not a lost request.
        return Vec::new();
    };
    for change in &pending.edits {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        engine.edit(Edit::new(
            engine.text(),
            change.range.clone(),
            &change.inserted,
        ));
    }
    match engine.highlight_outcome(pending.range.clone()) {
        Outcome::Ready(spans) => spans,
        Outcome::BudgetFallback => Vec::new(),
    }
}

fn merge(mut previous: Work, mut next: Work, text: &str) -> Work {
    if next.source.is_some() {
        return next;
    }
    previous.edits.append(&mut next.edits);
    let bytes: usize = previous.edits.iter().map(|edit| edit.inserted.len()).sum();
    if previous.edits.len() > MAX_EDITS || bytes > MAX_FILE {
        previous.source = Some(text.into());
        previous.edits.clear();
    }
    previous.revision = next.revision;
    previous.range = next.range;
    previous
}

#[derive(Default)]
pub(super) struct Highlighting {
    language: Option<Language>,
    path: Option<String>,
    fixed_language: bool,
    first_line: String,
    checked_revision: Option<u64>,
    worker: Option<Worker>,
    task: Option<ev_gui::Task<()>>,
    generation: u64,
    requested: Option<(u64, Range<usize>)>,
    result: Option<ResultSet>,
}

impl Highlighting {
    pub fn reset(&mut self) {
        self.worker = None;
        self.task = None;
        self.requested = None;
        self.result = None;
        self.generation += 1;
        self.checked_revision = None;
    }

    fn set_path(&mut self, path: &str, text: &str) {
        self.path = Some(path.into());
        self.fixed_language = Language::detect(path, "").is_some();
        self.first_line = detection_line(text).into();
        self.language = Language::detect(path, &self.first_line);
    }

    fn redetect(&mut self, text: &str, revision: u64) -> bool {
        if self.fixed_language || self.checked_revision == Some(revision) {
            return false;
        }
        self.checked_revision = Some(revision);
        let Some(path) = self.path.as_deref() else {
            return false;
        };
        let line = detection_line(text);
        if self.first_line == line {
            return false;
        }
        self.first_line.clear();
        self.first_line.push_str(line);
        let language = Language::detect(path, line);
        if self.language == language {
            return false;
        }
        self.reset();
        self.checked_revision = Some(revision);
        self.language = language;
        true
    }

    pub fn spans(&self, revision: u64) -> &[Span] {
        self.result
            .as_ref()
            .filter(|result| result.revision == revision)
            .map_or(&[], |result| result.spans.as_slice())
    }

    #[cfg(feature = "perf")]
    pub(super) fn take_worker_sample(&mut self, revision: u64) -> Option<crate::bench::Sample> {
        let result = self.result.as_mut()?;
        if result.revision != revision
            || self.requested.as_ref() != Some(&(result.revision, result.range.clone()))
        {
            return None;
        }
        result.sample.take()
    }

    fn covers(&self, revision: u64, visible: &Range<usize>) -> bool {
        self.requested.as_ref().is_some_and(|(rev, range)| {
            *rev == revision && range.start <= visible.start && range.end >= visible.end
        })
    }

    fn accept(&mut self, result: ResultSet, revision: u64) -> bool {
        if result.revision != revision
            || self.requested.as_ref() != Some(&(result.revision, result.range.clone()))
        {
            return false;
        }
        self.result = Some(result);
        true
    }
}

// bound detection even for a multi-megabyte first line, without splitting UTF-8.
fn detection_line(text: &str) -> &str {
    let mut end = text.len().min(256);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].split('\n').next().unwrap_or_default()
}

impl FileEditor {
    pub fn set_path(&mut self, path: &str, cx: &mut Context<Self>) {
        self.highlighting.reset();
        self.highlighting.set_path(path, self.buffer.text());
        self.buffer
            .track_syntax(self.highlighting.language.is_some());
        self.request_highlighting(cx);
    }

    pub(super) fn request_highlighting(&mut self, cx: &mut Context<Self>) {
        self.request_changes(cx);
        if self
            .highlighting
            .redetect(self.buffer.text(), self.buffer.revision())
        {
            self.buffer
                .track_syntax(self.highlighting.language.is_some());
        }
        let Some(language) = self.highlighting.language else {
            return;
        };
        if self.text().len() > MAX_FILE {
            self.highlighting.reset();
            self.buffer.track_syntax(false);
            return;
        }
        let last = (self.first_line + self.visible_rows + 1).min(self.buffer.rows());
        let visible =
            self.buffer.row_start(self.first_line)..self.buffer.row_end(last.saturating_sub(1));
        let revision = self.buffer.revision();
        if self.highlighting.covers(revision, &visible) {
            return;
        }
        let range = self.buffer.row_start(self.first_line.saturating_sub(8))
            ..self
                .buffer
                .row_end((last + 8).min(self.buffer.rows()).saturating_sub(1));
        let fresh = self.highlighting.worker.is_none();
        if fresh && !self.start_highlighting(language, cx) {
            return;
        }
        let changes = self.buffer.take_syntax_changes();
        let source = (fresh || changes.reset).then(|| self.text().to_owned());
        let edits = if source.is_some() {
            Vec::new()
        } else {
            changes.edits
        };
        self.highlighting.worker.as_ref().unwrap().submit(
            Work {
                source,
                edits,
                revision,
                range: range.clone(),
            },
            self.text(),
        );
        self.highlighting.requested = Some((revision, range));
    }

    fn start_highlighting(&mut self, language: Language, cx: &mut Context<Self>) -> bool {
        let Some(worker) = Worker::start(language) else {
            self.highlighting.language = None;
            self.buffer.track_syntax(false);
            return false;
        };
        let results = worker.results.clone();
        let generation = self.highlighting.generation;
        self.highlighting.worker = Some(worker);
        self.buffer.track_syntax(true);
        self.highlighting.task = Some(cx.spawn(async move |editor, cx| {
            while let Ok(result) = results.recv().await {
                if editor
                    .update(cx, |editor, cx| {
                        if editor.highlighting.generation == generation
                            && editor.highlighting.accept(result, editor.buffer.revision())
                        {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        true
    }

    #[cfg(feature = "perf")]
    pub(super) fn settle_highlighting(&mut self) {
        let Some(worker) = self.highlighting.worker.as_ref() else {
            return;
        };
        let Some((revision, range)) = &self.highlighting.requested else {
            return;
        };
        if self
            .highlighting
            .result
            .as_ref()
            .is_some_and(|result| result.revision == *revision && result.range == *range)
        {
            return;
        }
        // keep benchmark failures bounded even if a worker fails before publication.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match worker.results.try_recv() {
                Ok(result) if result.revision == *revision && result.range == *range => {
                    self.highlighting.result = Some(result);
                    break;
                }
                Ok(_) => continue,
                Err(async_channel::TryRecvError::Closed) => panic!("syntax worker failed"),
                Err(async_channel::TryRecvError::Empty) => {}
            }
            assert!(
                std::time::Instant::now() < deadline,
                "syntax worker timed out"
            );
            std::thread::sleep(std::time::Duration::from_micros(50));
        }
    }

    #[cfg(feature = "perf")]
    pub(super) fn highlighted(&self) -> bool {
        self.highlighting.result.as_ref().is_some_and(|result| {
            result.revision == self.buffer.revision()
                && self.highlighting.requested.as_ref()
                    == Some(&(result.revision, result.range.clone()))
                && !result.spans.is_empty()
        })
    }
}

#[cfg(test)]
#[path = "highlighting_tests.rs"]
mod tests;
