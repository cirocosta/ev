//! Bounded, immutable search data and a coalescing worker.
//!
//! This module deliberately owns no ev-gui entities or transcript state. The view
//! supplies display leaves through `Parse`; raw tool output bypasses parsing.

use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

pub const QUERY_BYTES: usize = 4 * 1024;
pub const HIT_LIMIT: usize = 100_000;
pub const EXCERPT_BYTES: usize = 16 * 1024;
const SCAN_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocumentId {
    pub entry: usize,
    pub item: usize,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    User,
    Review,
    Assistant,
    Tool,
    Stream,
}

#[derive(Clone, Debug)]
pub struct Document {
    pub id: DocumentId,
    pub source: Arc<str>,
}

/// A renderer leaf and its containing top-level Markdown block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leaf {
    pub block: usize,
    pub text: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub document: DocumentId,
    pub leaf: usize,
    pub block: usize,
    pub range: Range<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub capped: bool,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let end = floor_boundary(text, text.len().min(QUERY_BYTES));
        Self {
            text: text[..end].to_owned(),
            capped: end < text.len(),
        }
    }
}

#[derive(Clone)]
pub struct Request {
    pub generation: u64,
    pub revision: u64,
    pub query: Query,
    pub documents: Arc<[Document]>,
}

#[derive(Clone, Debug)]
pub struct Results {
    pub generation: u64,
    pub revision: u64,
    pub query: Query,
    pub hits: Vec<Hit>,
    /// At least one additional hit was found, rather than merely reaching the cap.
    pub capped: bool,
}

impl Results {
    pub fn accepts(&self, generation: u64, revision: u64) -> bool {
        self.generation == generation && self.revision == revision
    }

    pub fn count_label(&self) -> String {
        format!("{}{}", self.hits.len(), if self.capped { "+" } else { "" })
    }

    pub fn step(&self, active: Option<usize>, backwards: bool) -> Option<usize> {
        let count = self.hits.len();
        if count == 0 {
            return None;
        }
        Some(match (active.filter(|&at| at < count), backwards) {
            (None, false) => 0,
            (None | Some(0), true) => count - 1,
            (Some(at), true) => at - 1,
            (Some(at), false) => (at + 1) % count,
        })
    }

    pub fn retain_active(&self, previous: Option<&Hit>) -> Option<usize> {
        previous
            .and_then(|hit| {
                self.hits.iter().position(|candidate| {
                    let same_kind = candidate.document.kind == hit.document.kind
                        || matches!(
                            (candidate.document.kind, hit.document.kind),
                            (Kind::Assistant, Kind::Stream) | (Kind::Stream, Kind::Assistant)
                        );
                    same_kind
                        && candidate.document.entry == hit.document.entry
                        && candidate.document.item == hit.document.item
                        && candidate.leaf == hit.leaf
                        && candidate.range == hit.range
                })
            })
            .or_else(|| (!self.hits.is_empty()).then_some(0))
    }
}

/// Replaces only the changed suffix on transcript updates, never on query edits.
#[derive(Default)]
pub struct Sources {
    documents: Arc<[Document]>,
    revision: u64,
}

impl Sources {
    pub fn replace_from(&mut self, entry: usize, tail: impl IntoIterator<Item = Document>) {
        let prefix = self.documents.partition_point(|doc| doc.id.entry < entry);
        let mut next = self.documents[..prefix].to_vec();
        next.extend(tail);
        self.documents = next.into();
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn request(&self, generation: u64, query: Query) -> Request {
        Request {
            generation,
            revision: self.revision,
            query,
            documents: self.documents.clone(),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

/// The raw excerpt's range is relative to the original output. Its hit range is
/// relative to the excerpt, so decoration never needs a structured-view mapping.
#[derive(Debug, PartialEq, Eq)]
pub struct Excerpt<'a> {
    pub text: &'a str,
    pub source: Range<usize>,
    pub hit: Range<usize>,
}

pub fn excerpt<'a>(source: &'a str, hit: &Range<usize>) -> Option<Excerpt<'a>> {
    if hit.is_empty() || hit.len() > EXCERPT_BYTES || source.get(hit.clone()).is_none() {
        return None;
    }
    let context = (EXCERPT_BYTES - hit.len()) / 2;
    let start = ceil_boundary(source, hit.start.saturating_sub(context));
    let end = floor_boundary(source, source.len().min(start + EXCERPT_BYTES));
    Some(Excerpt {
        text: &source[start..end],
        source: start..end,
        hit: hit.start - start..hit.end - start,
    })
}

fn floor_boundary(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn ceil_boundary(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// Runs only on the worker; returned strings are display text, not markup.
pub type Parse = fn(Kind, &str) -> Vec<Leaf>;

type Parsed = Vec<(Document, Arc<[Leaf]>)>;

#[derive(Default)]
struct Mailbox {
    pending: Option<Request>,
    stopped: bool,
}

struct Shared {
    mailbox: Mutex<Mailbox>,
    ready: Condvar,
    generation: AtomicU64,
}

/// One active request and one newest pending request. Drop cancels work without
/// joining a thread on the view owner. The completion callback must not block.
pub struct Worker {
    shared: Arc<Shared>,
}

impl Worker {
    pub fn new(parse: Parse, mut completed: impl FnMut(Results) + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            mailbox: Mutex::new(Mailbox::default()),
            ready: Condvar::new(),
            generation: AtomicU64::new(0),
        });
        let worker = shared.clone();
        std::thread::spawn(move || {
            let mut parsed = Parsed::new();
            while let Some(request) = take_request(&worker) {
                if let Some(result) = scan(&request, parse, &mut parsed, || {
                    worker.generation.load(Ordering::Acquire) != request.generation
                }) {
                    completed(result);
                }
            }
        });
        Self { shared }
    }

    pub fn submit(&self, request: Request) {
        let mut mailbox = self.shared.mailbox.lock().unwrap();
        if mailbox.stopped {
            return;
        }
        self.shared
            .generation
            .store(request.generation, Ordering::Release);
        mailbox.pending = Some(request);
        self.shared.ready.notify_one();
    }

    /// Invalidates in-flight scans and queued requests on query cancellation.
    pub fn cancel(&self, generation: u64) {
        let mut mailbox = self.shared.mailbox.lock().unwrap();
        self.shared.generation.store(generation, Ordering::Release);
        mailbox.pending = None;
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let mut mailbox = self.shared.mailbox.lock().unwrap();
        mailbox.stopped = true;
        mailbox.pending = None;
        self.shared.generation.fetch_add(1, Ordering::Release);
        self.shared.ready.notify_one();
    }
}

fn take_request(shared: &Shared) -> Option<Request> {
    let mut mailbox = shared.mailbox.lock().unwrap();
    while !mailbox.stopped && mailbox.pending.is_none() {
        mailbox = shared.ready.wait(mailbox).unwrap();
    }
    if mailbox.stopped {
        None
    } else {
        mailbox.pending.take()
    }
}

fn scan(
    request: &Request,
    parse: Parse,
    parsed: &mut Parsed,
    cancelled: impl Fn() -> bool,
) -> Option<Results> {
    let mut result = Results {
        generation: request.generation,
        revision: request.revision,
        query: request.query.clone(),
        hits: Vec::new(),
        capped: false,
    };
    if request.query.text.is_empty() {
        return (!cancelled()).then_some(result);
    }
    let mut prefix = 0;
    for (index, document) in request.documents.iter().enumerate() {
        if cancelled() {
            return None;
        }
        let leaves = parsed_document(parsed, index, document, parse);
        prefix += 1;
        if !scan_document(document.id, &leaves, &mut result, &cancelled)? {
            break;
        }
    }
    // keep only the prefix still owned by this request, not a replaced tail.
    parsed.truncate(prefix);
    (!cancelled()).then_some(result)
}

fn parsed_document(
    parsed: &mut Parsed,
    index: usize,
    document: &Document,
    parse: Parse,
) -> Arc<[Leaf]> {
    if let Some((cached, leaves)) = parsed.get(index)
        && cached.id == document.id
        && Arc::ptr_eq(&cached.source, &document.source)
    {
        return leaves.clone();
    }
    parsed.truncate(index);
    let leaves: Arc<[Leaf]> = if document.id.kind == Kind::Tool {
        vec![Leaf {
            block: 0,
            text: document.source.clone(),
        }]
        .into()
    } else {
        parse(document.id.kind, &document.source).into()
    };
    parsed.push((document.clone(), leaves.clone()));
    leaves
}

fn scan_document(
    document: DocumentId,
    leaves: &[Leaf],
    result: &mut Results,
    cancelled: &impl Fn() -> bool,
) -> Option<bool> {
    for (leaf, text) in leaves.iter().enumerate() {
        if !scan_leaf(document, leaf, text, result, cancelled)? {
            return Some(false);
        }
    }
    Some(true)
}

fn scan_leaf(
    document: DocumentId,
    leaf: usize,
    text: &Leaf,
    result: &mut Results,
    cancelled: &impl Fn() -> bool,
) -> Option<bool> {
    let query = &result.query.text;
    let mut cursor = 0;
    let mut next_match = 0;
    while cursor < text.text.len() {
        if cancelled() {
            return None;
        }
        let end = floor_boundary(&text.text, text.text.len().min(cursor + SCAN_BYTES));
        let window_end = ceil_boundary(&text.text, text.text.len().min(end + query.len() - 1));
        let mut from = cursor.max(next_match);
        while let Some(offset) = text.text[from..window_end].find(query.as_str()) {
            let start = from + offset;
            if start >= end {
                break;
            }
            if result.hits.len() == HIT_LIMIT {
                result.capped = true;
                return Some(false);
            }
            next_match = start + query.len();
            result.hits.push(Hit {
                document,
                leaf,
                block: text.block,
                range: start..next_match,
            });
            from = next_match;
        }
        cursor = end;
    }
    Some(true)
}

#[cfg(test)]
#[path = "search/tests.rs"]
mod tests;
