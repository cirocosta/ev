//! Fill the document's index on the worker; accept only after this
//! frame's actual preview area is known, and retire displaced indices.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use ev_edit::highlight::{self, Language, Span};
use ev_live::row::document::{self, Document};
use ev_live::row::model::BlockKind;
use ev_live::{FileContent, Hub, RowBody};
use ev_ui::surface::{Anchor, Change, RowList, Surface};
use ev_ui::{Id, PaintCx};

use super::{
    Answer, CodePaint, CodeSyntax, Derived, DiagramKeys, MdPreview, PreviewList, PreviewPrepare,
    Retirement, derive_with_limits, text_of,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Geometry {
    width: u32,
    height: u32,
    scale: u32,
    theme: u64,
}

impl Geometry {
    /// The worker indexes at this width; the live surface owns height and
    /// uses its current viewport to carry rows and resolve the anchor.
    fn compatible_build(self, current: Self) -> bool {
        self.width == current.width && self.scale == current.scale && self.theme == current.theme
    }
}

/// A buffer revision is only unique within one file load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileRevision {
    pub(crate) editor: u64,
    pub(crate) generation: u64,
    pub(crate) number: u64,
}

impl FileRevision {
    pub(crate) fn of(serial: u64, editor: &ev_edit::editor::Editor) -> Self {
        Self {
            editor: serial,
            generation: editor.files.generation,
            number: editor.document().buffer().revision(),
        }
    }

    pub(super) fn same_load(self, other: Self) -> bool {
        self.editor == other.editor && self.generation == other.generation
    }
}

pub(crate) struct PreviewBasis {
    pub(crate) revision: FileRevision,
    pub(crate) route: Option<ev_live::FolderRoute>,
}

impl PreviewBasis {
    pub(crate) fn current(&self) -> bool {
        self.route
            .as_ref()
            .is_none_or(ev_live::FolderRoute::is_current)
    }
}

pub(crate) enum PreviewText {
    Editor(ev_edit::buffer::Snapshot),
    Disk(Arc<FileContent>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Request {
    ticket: u64,
    source_epoch: u64,
    revision: FileRevision,
    geometry: Geometry,
}

/// The one outstanding build's identity, for ordered probe assertions.
#[cfg(feature = "probe")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preparation {
    pub ticket: u64,
    pub revision: u64,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub theme: u64,
}

#[cfg(feature = "probe")]
struct BuildDrop(Option<std::sync::mpsc::Sender<std::thread::ThreadId>>);

#[cfg(feature = "probe")]
impl Drop for BuildDrop {
    fn drop(&mut self) {
        if let Some(sender) = &self.0 {
            let _ = sender.send(std::thread::current().id());
        }
    }
}

pub(super) struct Built {
    surface: Surface<PreviewList, PreviewPrepare>,
    list: PreviewList,
    base: PreviewList,
    changes: Vec<Change>,
    diagram_keys: Arc<DiagramKeys>,
    #[cfg(feature = "probe")]
    alive: Arc<()>,
    // both witnesses follow every data owner, including the index
    #[cfg(feature = "probe")]
    drop_probe: BuildDrop,
}

impl Built {
    fn new(
        result: &Result<Derived, String>,
        base: PreviewList,
        prepare: Arc<PreviewPrepare>,
        pool: &ev_ui::surface::Pool,
        width: f32,
        image_source: Option<&super::images::Source>,
    ) -> Self {
        let doc = result.as_ref().map_or_else(
            |_| Arc::new(Document::default()),
            |derived| Arc::clone(&derived.doc),
        );
        let changes = match result {
            Ok(derived) => derived
                .change
                .as_ref()
                .map(|(old, new)| Change {
                    old: old.clone(),
                    new: new.clone(),
                })
                .into_iter()
                .collect(),
            Err(_) => vec![Change {
                old: 0..base.len(),
                new: 0..0,
            }],
        };
        let mut list = PreviewList::new(Arc::clone(&doc), base.feed.with_rows(doc.rows.clone()));
        list.syntax = code_syntax(&doc, base.syntax.as_deref());
        if let Some(source) = image_source {
            list.images = Arc::new(super::images::Assets::derive(&doc, source, &base.images));
        }
        let mut surface = Surface::new(prepare, pool);
        surface.fill(list.clone(), [], width);
        let diagram_keys = Arc::new(DiagramKeys::new(&doc));
        Self {
            surface,
            list,
            base,
            changes,
            diagram_keys,
            #[cfg(feature = "probe")]
            alive: Arc::new(()),
            #[cfg(feature = "probe")]
            drop_probe: BuildDrop(None),
        }
    }
}

/// Parses known fences on the document worker. The preview bounds each
/// fence, and the total here bounds this pass across large documents.
fn code_syntax(doc: &Document, prior: Option<&CodeSyntax>) -> Option<Arc<CodeSyntax>> {
    let mut room = 128 * 1024;
    let mut syntax = CodeSyntax::default();
    let mut rows = doc.rows.iter().peekable();
    let mut tail = Vec::new();
    let mut stamp = None;
    while let Some(row) = rows.next() {
        if room == 0 {
            break;
        }
        let RowBody::Text(block) = &*row.body else {
            continue;
        };
        let BlockKind::Code {
            lang,
            first_line: 1,
        } = &block.kind
        else {
            continue;
        };
        let Some(language) = Language::from_fence(lang) else {
            continue;
        };

        let id = row.id.0;
        tail.clear();
        while let Some(&row) = rows.peek() {
            let RowBody::Text(block) = &*row.body else {
                break;
            };
            if !matches!(
                block.kind,
                BlockKind::Code {
                    first_line: 2..,
                    ..
                }
            ) {
                break;
            }
            tail.push((row.id.0, block.text.as_ref()));
            rows.next();
        }
        let head = if tail.is_empty() {
            block.text.trim_end_matches('\n')
        } else {
            &block.text
        };
        let bytes = tail
            .iter()
            .fold(head.len(), |n, (_, text)| n + 1 + text.len());
        if bytes == 0 || bytes > room {
            continue;
        }
        room -= bytes;

        let chunks = || std::iter::once((id, head)).chain(tail.iter().copied());
        let old_tail = prior.and_then(|prior| prior.tails.get(&id));
        let same_fence = old_tail.map_or(tail.is_empty(), |old| {
            old.iter().copied().eq(tail.iter().map(|&(id, _)| id))
        });
        if let Some(prior) = prior
            && same_fence
            && prior.rows.contains_key(&id)
        {
            // an admitted fence installs all its chunks, even those with
            // no colored bytes. their offsets and lexical context agree.
            for (id, _) in chunks() {
                syntax.rows.insert(id, prior.rows[&id].clone());
            }
            if let Some(old_tail) = old_tail {
                syntax.tails.insert(id, Arc::clone(old_tail));
            }
            continue;
        }

        if tail.is_empty() {
            let spans = highlight::highlight_language(language, head);
            syntax
                .rows
                .insert(id, colored_row(prior, id, spans, &mut stamp));
            continue;
        }

        // the markdown splitter drops exactly the newline at each
        // boundary. add it back, keeping any blank lines in the chunks.
        let mut fence = String::with_capacity(bytes);
        fence.push_str(head);
        for &(_, text) in &tail {
            fence.push('\n');
            fence.push_str(text);
        }
        let spans = highlight::highlight_language(language, &fence);
        let mut remaining = spans.as_slice();
        let mut at = 0;
        for (id, text) in chunks() {
            let visible = visible_spans(&mut remaining, at, text);
            syntax
                .rows
                .insert(id, colored_row(prior, id, visible, &mut stamp));
            at += text.len() + 1;
        }
        syntax
            .tails
            .insert(id, tail.iter().map(|&(id, _)| id).collect());
    }
    (!syntax.rows.is_empty()).then(|| Arc::new(syntax))
}

/// Projects whole-fence spans onto the bytes painted in one row.
fn visible_spans(remaining: &mut &[Span], at: usize, text: &str) -> Vec<Span> {
    let end = at + text.trim_end_matches('\n').len();
    let spans = *remaining;
    let first = spans.partition_point(|span| span.range.end <= at);
    *remaining = &spans[first..];
    remaining
        .iter()
        .take_while(|span| span.range.start < end)
        .filter_map(|span| {
            let start = span.range.start.max(at);
            let end = span.range.end.min(end);
            (start < end).then_some(Span {
                range: start - at..end - at,
                role: span.role,
            })
        })
        .collect()
}

fn colored_row(
    prior: Option<&CodeSyntax>,
    id: u64,
    spans: Vec<Span>,
    batch: &mut Option<u32>,
) -> Option<CodePaint> {
    static NEXT_STAMP: AtomicU32 = AtomicU32::new(1);
    if spans.is_empty() {
        return None;
    }
    if let Some(old) = prior
        .and_then(|prior| prior.rows.get(&id))
        .and_then(Option::as_ref)
        && old.spans.as_ref() == spans.as_slice()
    {
        return Some(old.clone());
    }
    // the surface also keys by row id, so changed rows in one build can
    // share a stamp. zero means plain code, including over-budget rows.
    let stamp = *batch.get_or_insert_with(|| NEXT_STAMP.fetch_add(1, Ordering::Relaxed));
    Some(CodePaint {
        spans: spans.into(),
        stamp,
    })
}

pub(super) struct Candidate {
    answer: Answer,
    built: Box<Built>,
}

impl MdPreview {
    /// The outstanding request remains occupied through candidate layout.
    #[cfg(feature = "probe")]
    pub fn preparation(&self) -> Option<Preparation> {
        self.asked.map(|asked| Preparation {
            ticket: asked.ticket,
            revision: asked.revision.number,
            width: f32::from_bits(asked.geometry.width),
            height: f32::from_bits(asked.geometry.height),
            scale: f32::from_bits(asked.geometry.scale),
            theme: asked.geometry.theme,
        })
    }
    pub(crate) fn declare_area(&mut self, ui: &ev_ui::Ui) {
        self.area = Some(ui.scoped(Id::new("md-preview-area")));
        self.declared_content = self.words().is_none();
    }

    pub(crate) fn change_source(&mut self) {
        // the old ticket still owns the slot until its completion is retired
        self.source_epoch = self.source_epoch.wrapping_add(1);
    }

    pub(crate) fn shows_revision(&self, revision: Option<FileRevision>) -> bool {
        self.shown == revision
    }

    pub(crate) fn shown_disk_revision(&self, serial: u64) -> Option<FileRevision> {
        self.shown.filter(|revision| revision.editor == serial)
    }

    pub(crate) fn discard_unavailable_line(&mut self, saved: Option<FileRevision>) {
        // A source position sampled from a discarded draft cannot be
        // applied to the saved document or a newly opened editor.
        if self.want_line.is_some_and(|wanted| {
            wanted.revision.is_some_and(|requested| {
                saved.is_none_or(|saved| {
                    !requested.same_load(saved) || requested.number > saved.number
                })
            })
        }) {
            self.want_line = None;
        }
    }

    pub(crate) fn detach_source(&mut self, saved: Option<FileRevision>) {
        self.discard_unavailable_line(saved);
        if self
            .asked
            .is_some_and(|asked| Some(asked.revision) != saved)
        {
            self.change_source();
        }
        if !self.shows_revision(saved) {
            // keep the old surface as the worker's diff base, not as visible content
            self.shown = None;
            self.failed = None;
            self.declared_content = false;
            self.presented_node = None;
        }
    }

    /// A complete answer waits for layout, with the asked slot occupied.
    pub(crate) fn answer(&mut self, answer: Answer, hub: &Hub, retirement: &Retirement) {
        // take once before branching; never destroy a payload under its lock
        let built = answer.take_built();
        let matching = answer.generation == self.generation
            && self.asked.is_some_and(|asked| {
                asked.ticket == answer.ticket && asked.revision.number == answer.revision
            });
        if matching
            && self.candidate.is_none()
            && let Some(built) = built
        {
            self.candidate = Some(Candidate { answer, built });
            return;
        }
        answer.retire_taken(built, hub, retirement);
    }

    /// Paint the state build declared, then adopt against its actual area.
    pub(crate) fn paint(
        &mut self,
        cx: &mut PaintCx,
        basis: Option<&PreviewBasis>,
        split: bool,
        hub: &Hub,
        retirement: &Retirement,
    ) -> Option<Geometry> {
        let area = cx.rect(self.area?)?;
        if area.w <= 0.0 || area.h <= 0.0 {
            return None;
        }
        let geometry = Geometry {
            width: area.w.to_bits(),
            height: area.h.to_bits(),
            scale: cx.scale().0.to_bits(),
            theme: self.theme_epoch,
        };
        if self.declared_content {
            self.poses.paint(
                &mut self.view,
                cx,
                (None, false),
                &self.prepare.feed.pictures,
                &self.waker,
                retirement.tiles(hub),
            );
            self.poses_painted = true;
            self.view.note_selection_scene(cx);
            let surface = self.view.surface();
            let headers = self.poses.track_headers(surface, cx.scale());
            if self.code_headers.track(surface, surface.shown_viewport()) || headers {
                cx.request_frame();
            }
        }
        if self
            .expanded
            .as_ref()
            .is_some_and(|view| view.declared.is_some())
        {
            self.deferred = Some(geometry);
            return None;
        }
        self.finalize(cx, basis, split, geometry, hub, retirement);
        Some(geometry)
    }

    pub(crate) fn finalize_expansion(
        &mut self,
        cx: &mut PaintCx,
        basis: Option<&PreviewBasis>,
        split: bool,
        hub: &Hub,
        retirement: &Retirement,
    ) -> Option<Geometry> {
        let geometry = self.deferred.take()?;
        self.finalize(cx, basis, split, geometry, hub, retirement);
        Some(geometry)
    }

    fn finalize(
        &mut self,
        cx: &mut PaintCx,
        basis: Option<&PreviewBasis>,
        split: bool,
        geometry: Geometry,
        hub: &Hub,
        retirement: &Retirement,
    ) {
        if let Some(candidate) = self.candidate.take() {
            if let Some(basis) = basis {
                self.accept(candidate, basis, split, geometry, hub, retirement);
                cx.request_frame();
            } else {
                self.asked = None;
                candidate
                    .answer
                    .retire_taken(Some(candidate.built), hub, retirement);
            }
        }
    }

    fn accept(
        &mut self,
        candidate: Candidate,
        basis: &PreviewBasis,
        split: bool,
        geometry: Geometry,
        hub: &Hub,
        retirement: &Retirement,
    ) {
        let revision = basis.revision;
        let Candidate { answer, mut built } = candidate;
        let Some(asked) = self.asked.filter(|asked| asked.ticket == answer.ticket) else {
            answer.retire_taken(Some(built), hub, retirement);
            return;
        };
        self.asked = None;
        self.limits = Some(answer.limits.clone());
        let built_revision = asked.revision;
        let advances = self.shown.is_none_or(|shown| {
            !shown.same_load(built_revision) || shown.number < built_revision.number
        });
        // keep the reader's place and Find through transient empty or refused drafts.
        let has_content = answer.result.is_ok() && !built.list.doc.is_empty();
        if answer.generation != self.generation
            || asked.source_epoch != self.source_epoch
            || !built_revision.same_load(revision)
            || built_revision.number > revision.number
            || !advances
            || (built_revision != revision && !has_content)
            || !asked.geometry.compatible_build(geometry)
            || !Arc::ptr_eq(&built.base.doc.ids, &self.list.doc.ids)
            || !built.base.feed.same_reader_state(&self.list.feed)
            || !Arc::ptr_eq(&built.base.images, &self.list.images)
            // the registry can invalidate the route while paint is in progress
            || !basis.current()
        {
            answer.retire_taken(Some(built), hub, retirement);
            return;
        }
        if let Some(expanded) = self.expanded.take() {
            retirement.expanded(hub, expanded);
        }
        let previous = Arc::clone(self.document());
        self.retire_images(Some(&built.list.images));
        let surface = self.view.surface_mut();
        // show new text at the document start while editing in Split.
        // Preview and Find keep their reading positions.
        let keep_top = split
            && has_content
            && self.search.is_none()
            && self
                .shown
                .is_some_and(|shown| shown.same_load(built_revision))
            && previous.ids.first().is_some_and(|&id| {
                built.list.doc.ids.first() != Some(&id)
                    && surface.anchor() == Anchor::Row { id, offset: 0.0 }
            });
        surface.adopt(&mut built.surface, &built.changes);
        if keep_top {
            surface.scroll_to_top();
        }
        std::mem::swap(&mut self.list, &mut built.list);
        // keep displaced keys inside the complete payload sent to retirement.
        std::mem::swap(&mut self.diagram_keys, &mut built.diagram_keys);
        self.shown = Some(built_revision);
        self.failed = answer
            .result
            .as_ref()
            .err()
            .map(|reason| ev_edit::preview::markdown_unavailable(reason).into());
        if let Some(search) = &mut self.search
            && !search.query().is_empty()
        {
            let query = search.query().to_owned();
            search.start(self.list.feed().rows().clone(), &query);
        }
        retirement.built(hub, built);
        let base = match answer.result {
            Ok(derived) => derived.base,
            Err(_) => Arc::from([]),
        };
        hub.retire((previous, base));
        // An intermediate build may be useful to display, but it must
        // not resolve a line sampled from a newer editor revision.
        if let Some(wanted) = self.want_line {
            if wanted
                .revision
                .is_some_and(|requested| !requested.same_load(built_revision))
            {
                // A different load (including disk) cannot interpret an editor handoff.
                self.want_line = None;
            } else if !self.document().is_empty()
                && wanted
                    .revision
                    .is_none_or(|requested| built_revision.number >= requested.number)
            {
                self.want_line = None;
                self.show_line(wanted.line);
            }
        }
    }

    /// Start the sole next job from post-layout geometry and reader state.
    pub(crate) fn sync(
        &mut self,
        hub: &Hub,
        (source, revision): (PreviewText, FileRevision),
        geometry: Geometry,
        settings: Option<&std::path::Path>,
        post: impl FnOnce(Answer) + Send + 'static,
    ) {
        if self.asked.is_some() || self.shown == Some(revision) {
            return;
        }
        self.ticket = self.ticket.wrapping_add(1);
        self.asked = Some(Request {
            ticket: self.ticket,
            source_epoch: self.source_epoch,
            revision,
            geometry,
        });
        let (generation, ticket) = (self.generation, self.ticket);
        let base = self.list.clone();
        let image_source = self.image_source.clone();
        let limits = self.limits.clone();
        let settings = settings.map(std::path::Path::to_path_buf);
        let (prepare, pool) = (Arc::clone(&self.prepare), Arc::clone(&self.pool));
        #[cfg(feature = "probe")]
        let gate = self.gate.clone();
        #[cfg(feature = "probe")]
        let posted = self.gate.clone();
        hub.compute(
            move || {
                #[cfg(feature = "probe")]
                gate.wait();
                let limits = limits.unwrap_or_else(|| {
                    settings.as_deref().map_or_else(
                        || Ok(document::Limits::default()),
                        crate::settings::store::preview_limits,
                    )
                });
                #[allow(unused_mut)] // the probe installs a witness before sharing
                let mut result = limits.clone().and_then(|limits| {
                    let editor_text;
                    let text = match &source {
                        PreviewText::Editor(snapshot) => {
                            editor_text = text_of(snapshot);
                            &editor_text
                        }
                        PreviewText::Disk(file) => &file.content,
                    };
                    derive_with_limits(text, Arc::clone(&base.doc.ids), limits)
                });
                #[cfg(feature = "probe")]
                gate.record(&mut result);
                #[allow(unused_mut)] // the probe records the built owner's lifetime
                let mut built = Built::new(
                    &result,
                    base,
                    prepare,
                    &pool,
                    f32::from_bits(geometry.width),
                    image_source.as_ref(),
                );
                #[cfg(feature = "probe")]
                {
                    *gate
                        .build_last
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(Arc::downgrade(&built.alive));
                    built.drop_probe = BuildDrop(
                        gate.build_drops
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone(),
                    );
                }
                (result, limits, built)
            },
            move |(result, limits, built)| {
                post(Answer {
                    generation,
                    revision: revision.number,
                    ticket,
                    result,
                    limits,
                    built: Arc::new(Mutex::new(Some(Box::new(built)))),
                });
                #[cfg(feature = "probe")]
                posted.did_post();
            },
        );
    }
}

#[cfg(test)]
mod keys_tests;
#[cfg(test)]
mod search_tests;
