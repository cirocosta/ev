//! JSON preview is an opt-in view of the file editor, never a second editor.

mod model;

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use ev_draw::color::Paint;
use ev_edit::buffer::Snapshot;
use ev_edit::doc::Document;
use ev_host::Waker;
use ev_ui::{Align, Edges, Id, PaintCx, Role, Sizing, Style, Truncate, Ui};

use crate::chrome::controls::{self, Button, Kind};
use crate::chrome::page_shell::typed;
use crate::icons::{self, Icon, Mark};
use crate::theme::{Styles, Type, height, icon, role, space};

pub(crate) use model::Format;
use model::{Body, MAX_BYTES, Model, Row};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Revision(pub u64, pub u64, pub u64, pub u64);

// One job (including an unread answer) per window, not per file or pane.
// Closing or moving a tab does not release the slot early. No queued snapshots.
#[derive(Default)]
pub(crate) struct Worker {
    job: Option<(Revision, Receiver<Model>)>,
    #[cfg(feature = "probe")]
    pub hold: bool,
}

impl Worker {
    #[cfg(feature = "probe")]
    pub fn pending(&self) -> bool {
        self.job.is_some()
    }

    pub(crate) fn take(&mut self) -> Option<(Revision, Model)> {
        #[cfg(feature = "probe")]
        if self.hold {
            return None;
        }
        let (revision, answer) = self.job.as_ref()?;
        let revision = *revision;
        let result = answer.try_recv();
        if result.as_ref().err() != Some(&TryRecvError::Empty) {
            self.job = None;
        }
        result.ok().map(|model| (revision, model))
    }

    pub(crate) fn start(
        &mut self,
        hub: &ev_live::Hub,
        (inbox, wake): (&Arc<crate::wiring::Inbox>, &Waker),
        revision: Revision,
        format: Format,
        doc: &Document,
    ) {
        if self.job.is_some() {
            return;
        }
        let suffix = doc.final_eol();
        let buffer = doc.buffer();
        let cut = buffer.len() + suffix.len() > MAX_BYTES;
        let snapshot = (!cut || format == Format::Lines).then(|| buffer.snapshot());
        let (send, receive) = mpsc::sync_channel(1);
        self.job = Some((revision, receive));
        let (inbox, wake) = (Arc::clone(inbox), wake.clone());
        hub.compute(
            move || {
                std::panic::catch_unwind(|| prepare_snapshot(snapshot, suffix, format, cut))
                    .unwrap_or_else(|_| Model {
                        says: "Could not prepare JSON preview. The full text is in Edit.".into(),
                        ..Model::default()
                    })
            },
            move |answer| {
                if send.send(answer).is_ok() {
                    inbox.push(crate::wiring::Mail::JsonPreviewReady, &wake);
                }
            },
        );
    }
}

fn prepare_snapshot(snapshot: Option<Snapshot>, suffix: &str, format: Format, cut: bool) -> Model {
    let mut source = String::new();
    if let Some(snapshot) = snapshot {
        let mut end = snapshot.len().min(MAX_BYTES);
        if end < snapshot.len() {
            // No more than three bytes to the previous UTF-8 boundary.
            while snapshot.bytes_from(end)[0] & 0xc0 == 0x80 {
                end -= 1;
            }
        }
        source = snapshot.slice(0..end).into_owned();
        if !cut {
            source.push_str(suffix);
        }
    }
    model::prepare(source, format, cut)
}

#[cfg(test)]
#[test]
fn jsonl_snapshot_cut_inside_a_utf8_character_keeps_only_complete_records() {
    let source = format!("true\n\"{}🦀\"\n", "a".repeat(MAX_BYTES - 7));
    let model = prepare_snapshot(Some(Snapshot::from_text(&source)), "", Format::Lines, true);
    assert_eq!(model.source, "true\n");
    assert_eq!(model.rows.len(), 1);
    assert!(model.says.contains("2.5 MiB"), "{}", model.says);
}

#[derive(Default)]
pub(crate) struct View {
    revision: Option<Revision>,
    model: Model,
    folded: Vec<bool>,
    visible: Vec<usize>,
    reset_scroll: bool,
    viewport: Option<(Id, f32)>,
}

impl View {
    pub(crate) fn current(&self, revision: Revision) -> bool {
        self.revision == Some(revision)
    }

    pub(crate) fn adopt(&mut self, revision: Revision, model: Model) {
        self.revision = Some(revision);
        self.folded = vec![false; model.rows.len()];
        self.model = model;
        self.project();
        self.reset_scroll = true;
    }

    fn project(&mut self) {
        self.visible.clear();
        let mut i = 0;
        while let Some(row) = self.model.rows.get(i) {
            self.visible.push(i);
            i = if self.folded[i] {
                row.end.expect("only container headers can fold")
            } else {
                i + 1
            };
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        (styles, marks): (&Styles, &mut Vec<Mark>),
        revision: Revision,
    ) {
        self.viewport = None;
        if !self.current(revision) {
            return;
        }
        if self.visible.is_empty() {
            return;
        }
        let scroll = Id::new("json-rows");
        if std::mem::take(&mut self.reset_scroll) {
            ui.set_scroll_offset(scroll, 0.0);
        }
        let viewport = ui.rect(scroll).map_or(ui.input().size.h, |rect| rect.h);
        self.viewport = Some((ui.scoped(scroll), viewport));
        let y = ui.scroll_offset_of(scroll);
        let start = ((y / HEIGHT) as usize)
            .saturating_sub(4)
            .min(self.visible.len());
        let end = (((y + viewport) / HEIGHT).ceil() as usize)
            .saturating_add(4)
            .min(self.visible.len());
        let mut toggle = None;
        ui.scroll(scroll, &Style::column().grow(), |ui| {
            ui.spacer(Sizing::Fixed(0.0), Sizing::Fixed(TOP));
            skip(ui, start);
            for &i in &self.visible[start..end] {
                if row(ui, (styles, &mut *marks), &self.model, i, self.folded[i]) {
                    toggle = Some(i);
                }
            }
            skip(ui, self.visible.len() - end);
            // Keep the toggled header at its old y even when folding the last
            // rows would otherwise clamp the scroll offset upward.
            ui.spacer(
                Sizing::Fixed(0.0),
                Sizing::Fixed((viewport - HEIGHT).max(0.0)),
            );
        });
        if let Some(i) = toggle {
            self.folded[i] = !self.folded[i];
            self.project();
            ui.request_frame();
        }
    }

    /// Both mounted rows and the trailing spacer use the build's viewport.
    /// After layout changes it, renew that declaration once on the next frame.
    #[allow(clippy::float_cmp)] // compare the same rounded layout coordinate across frames
    pub(crate) fn correct_viewport(&self, cx: &mut PaintCx) {
        if let Some((scroll, height)) = self.viewport
            && cx.visible_rect(scroll).is_some()
            && cx.rect(scroll).is_some_and(|rect| rect.h != height)
        {
            cx.request_frame();
        }
    }
}

const HEIGHT: f32 = height::SMALL;
/// Above the first row.
const TOP: f32 = space::S8;
/// The most of a key or a value that a row draws. The rest is in the other view, and
/// the row says how long it is.
const MAX_ROW_BYTES: usize = 512;

#[allow(clippy::cast_precision_loss)] // row count is capped at 10,000
fn skip(ui: &mut Ui, n: usize) {
    if n != 0 {
        ui.spacer(Sizing::Fixed(0.0), Sizing::Fixed(n as f32 * HEIGHT));
    }
}

/// The gutter a chevron sits in. A row that does not fold keeps it empty,
/// so the keys of one level line up.
const GUTTER: f32 = space::S16;
/// How far each level is in from the one that holds it.
const INDENT: f32 = space::S16;

fn row(
    ui: &mut Ui,
    (styles, marks): (&Styles, &mut Vec<Mark>),
    model: &Model,
    i: usize,
    folded: bool,
) -> bool {
    let row = &model.rows[i];
    let id = Id::new("json-row").with(i as u64);
    let style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(HEIGHT))
        .padding(Edges {
            left: space::S8 + f32::from(row.depth) * INDENT,
            right: space::S12,
            ..Edges::default()
        })
        .align(Align::Start, Align::Center)
        .clip();
    if row.end.is_none() {
        ui.container(id, &style, |ui| {
            ui.spacer(Sizing::Fixed(GUTTER), Sizing::Fixed(0.0));
            row_text(ui, styles, model, row, false);
        });
        return false;
    }
    let label = match (row.text(&model.source), folded) {
        ("{", true) => "Expand object",
        ("{", false) => "Collapse object",
        (_, true) => "Expand array",
        (_, false) => "Collapse array",
    };
    ui.control(id, Role::Button, label, &style, |ui, state| {
        let ink = if state.focused {
            role::BLUE
        } else {
            role::TEXT_3
        };
        let chevron = if folded {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };
        icons::declare(ui, marks, Id::new("fold"), chevron, icon::SMALL, ink);
        ui.spacer(Sizing::Fixed(GUTTER - icon::SMALL), Sizing::Fixed(0.0));
        row_text(ui, styles, model, row, folded);
    })
    .clicked
}

fn row_text(ui: &mut Ui, styles: &Styles, model: &Model, row: &Row, folded: bool) {
    let label = |ui: &mut Ui, id, text, ink| {
        ui.label(Id::new(id), text, &typed(styles, Type::MONO, ink), false);
    };
    if let Some(span) = &row.key {
        label(ui, "key", head(&model.source[span.clone()]), role::BLUE);
        label(ui, "colon", ": ", role::TEXT);
    }
    let text = row.text(&model.source);
    let ink = match (&row.body, text.as_bytes().first()) {
        (Body::Error(_), _) => role::DANGER,
        (Body::Token(_), Some(b'"')) => role::SUCCESS,
        (Body::Token(_), Some(b't' | b'f' | b'n')) => role::QUESTION,
        (Body::Token(_), _) => role::ACCENT,
        _ => role::TEXT,
    };
    let (text, comma) = if let Some(end) = row.end.filter(|_| folded) {
        (
            if text == "{" {
                "{\u{2026}}"
            } else {
                "[\u{2026}]"
            },
            model.rows[end - 1].comma,
        )
    } else {
        (text, row.comma)
    };
    // the pane's edge cuts a value with an ellipsis, never in silence
    let ink = typed(styles, Type::MONO, ink);
    ui.label_truncating(Id::new("value"), head(text), &ink, Truncate::End);
    if comma {
        label(ui, "comma", ",", role::TEXT);
    }
    if let Some(size) = &row.size {
        ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(0.0));
        let faint = typed(styles, Type::UI, role::TEXT_3);
        ui.label(Id::new("size"), size, &faint, false);
    }
}

/// The start of `text` that a row draws.
fn head(text: &str) -> &str {
    &text[..text.floor_char_boundary(MAX_ROW_BYTES)]
}

/// Declares the bar above the file: what the preview shows of it, and the
/// way to the other view, which only shows the text of a `read_only` file.
/// Returns whether that was clicked.
pub(crate) fn toggle(
    ui: &mut Ui,
    styles: &Styles,
    shown: Option<(&View, Revision)>,
    read_only: bool,
) -> bool {
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .padding(Edges {
            left: space::S12,
            right: space::S8,
            ..Edges::default()
        })
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    let mut clicked = false;
    ui.container(Id::new("json-toolbar"), &bar, |ui| {
        let says = match shown {
            None => "",
            Some((view, revision)) if !view.current(revision) => "Preparing JSON preview\u{2026}",
            Some((view, _)) => &view.model.says,
        };
        let quiet = typed(styles, Type::UI, role::TEXT_2);
        let room = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("json-says"), &room, |ui| {
            ui.label_truncated(Id::new("t"), says, &quiet);
        });
        let name = match (shown, read_only) {
            (None, _) => "Preview",
            (Some(_), true) => "Source",
            (Some(_), false) => "Edit",
        };
        let look = Button::new(Kind::Secondary, name);
        clicked = controls::button(ui, styles, None, Id::new("json-toggle"), look);
    });
    let line = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(1.0))
        .fill(Paint::indexed(role::LINE));
    ui.container(Id::new("json-line"), &line, |_| {});
    clicked
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use ev_draw::{
        arena::{Arena, HeapBlocks},
        atlas::Atlas,
        geom::Rect,
        render::NullRenderer,
        text::FixedShaper,
    };
    use ev_host::{Button, Event, Pointer, PointerKind, Script, Scroll, ScrollUnit, WindowOptions};
    use ev_ui::{App, Driver, NullPresenter, Theme};

    #[derive(Debug, Default)]
    struct Seen {
        bounds: Option<Rect>,
        tail: Option<Rect>,
        visible: Vec<usize>,
        mounted: usize,
        first: Option<Rect>,
        last: Option<Rect>,
    }

    struct Json {
        view: View,
        styles: Styles,
        revision: Revision,
        marks: Vec<Mark>,
        scroll: Option<Id>,
        seen: Seen,
        shown: bool,
    }

    impl App for Json {
        fn build(&mut self, ui: &mut Ui) {
            self.marks.clear();
            if !self.shown {
                return;
            }
            toggle(ui, &self.styles, Some((&self.view, self.revision)), false);
            self.scroll = Some(ui.scoped(Id::new("json-rows")));
            self.view
                .show(ui, (&self.styles, &mut self.marks), self.revision);
        }

        fn paint(&mut self, cx: &mut PaintCx) {
            let scroll = self.scroll.unwrap();
            let geometry = cx.geometry();
            let cell = |i| Id::within(scroll, Id::new("json-row").with(i as u64));
            let tail = geometry
                .get(scroll)
                .and_then(|root| {
                    (root.index() + 1..geometry.len())
                        .filter_map(|i| geometry.node(i))
                        .filter(|node| node.parent() == Some(root.index()))
                        .next_back()
                })
                .map(|node| node.rect());
            self.seen = Seen {
                bounds: cx.visible_rect(scroll),
                tail,
                visible: (0..self.view.model.rows.len())
                    .filter(|&i| cx.visible_rect(cell(i)).is_some())
                    .collect(),
                mounted: (0..self.view.model.rows.len())
                    .filter(|&i| cx.rect(cell(i)).is_some())
                    .count(),
                first: cx.rect(cell(0)),
                last: cx.rect(cell(self.view.model.rows.len().saturating_sub(1))),
            };
            self.view.correct_viewport(cx);
        }
    }

    type Bench = Script<Driver<Json, NullPresenter>>;

    fn world(source: String, format: Format) -> Bench {
        let revision = Revision(1, 1, 1, 1);
        let mut view = View::default();
        view.adopt(revision, model::prepare(source, format, false));
        let shaper = Arc::new(FixedShaper);
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        let atlas = Atlas::default();
        let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone());
        let theme = Theme::dark(&*shaper);
        let styles = Styles::new(&*shaper);
        Script::new(Driver::new(
            Json {
                view,
                styles,
                revision,
                marks: Vec::new(),
                scroll: None,
                seen: Seen::default(),
                shown: true,
            },
            NullPresenter(renderer),
            shaper,
            atlas,
            arena,
            WindowOptions {
                size: (400.0, 300.0),
                ..WindowOptions::default()
            },
            theme,
        ))
    }

    fn settle(script: &mut Bench) -> usize {
        let window = script.windows()[0];
        for n in 0..8 {
            if !script.frame(window) {
                return n;
            }
        }
        panic!("did not settle");
    }

    fn wheel(script: &mut Bench, dy: f32) {
        let window = script.windows()[0];
        script.send(
            window,
            Event::Scroll(Scroll::new((0.0, dy), ScrollUnit::Pixels).with_position((100.0, 100.0))),
        );
        settle(script);
    }

    fn fold(script: &mut Bench) {
        let window = script.windows()[0];
        let rect = script.handler().app().seen.first.unwrap();
        let at = (rect.x + 10.0, rect.y + 12.0);
        for kind in [PointerKind::Down, PointerKind::Up] {
            script.send(
                window,
                Event::Pointer(
                    Pointer::new(kind, at)
                        .with_button(Button::Left)
                        .with_clicks(1),
                ),
            );
            settle(script);
        }
    }

    fn flat_array(count: usize) -> String {
        format!(
            "[{}]",
            (0..count)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",")
        )
    }

    #[test]
    fn resize_updates_visible_rows_and_bottom_padding_then_idles() {
        let mut script = world(flat_array(100), Format::Document);
        let window = script.windows()[0];
        settle(&mut script);
        assert_eq!(script.handler().app().view.model.rows.len(), 102);
        let small = 300.0 + 240.0 - script.handler().app().seen.bounds.unwrap().h;
        assert!(script.resize(window, (400.0, small), 1.0));
        settle(&mut script);
        let before = &script.handler().app().seen;
        assert_eq!(before.bounds.unwrap().h, 240.0);
        assert_eq!(before.visible, (0..10).collect::<Vec<_>>());
        assert_eq!(before.tail.unwrap().h, 216.0);

        assert!(script.resize(window, (400.0, small + 240.0), 1.0));
        assert_eq!(settle(&mut script), 1);
        let after = &script.handler().app().seen;
        assert_eq!(after.bounds.unwrap().h, 480.0);
        assert_eq!(after.visible, (0..20).collect::<Vec<_>>());
        assert_eq!(after.tail.unwrap().h, 456.0);
        assert!(after.mounted <= 20 + 8 + 1);

        // Keep the last visible row at the top, as intentional padding allows.
        wheel(&mut script, -10000.0);
        let before = &script.handler().app().seen;
        assert_eq!(before.tail.unwrap().h, 456.0);
        assert_eq!(before.visible, vec![101]);
        assert_eq!(before.last.unwrap().y, before.bounds.unwrap().y);
        assert!(script.resize(window, (400.0, small), 1.0));
        assert_eq!(settle(&mut script), 1);
        let after = &script.handler().app().seen;
        assert_eq!(after.tail.unwrap().h, 216.0);
        assert_eq!(after.visible, vec![101]);
        assert_eq!(after.last.unwrap().y, after.bounds.unwrap().y);
    }

    #[test]
    fn fold_wheel_and_width_change_do_not_need_viewport_correction() {
        let mut script = world(flat_array(100), Format::Document);
        let window = script.windows()[0];
        settle(&mut script);
        fold(&mut script);
        assert_eq!(script.handler().app().view.visible, vec![0]);
        fold(&mut script);
        assert_eq!(script.handler().app().view.visible.len(), 102);
        wheel(&mut script, -48.0);
        assert_eq!(script.handler().app().seen.visible.first(), Some(&1));
        // No pointer motion or artificial invalidation during this step.
        assert!(script.resize(window, (600.0, 300.0), 1.0));
        assert_eq!(settle(&mut script), 0);
        assert_eq!(script.handler().app().seen.visible.first(), Some(&1));
    }

    #[test]
    fn clipped_empty_and_short_fractional_viewports_settle() {
        for source in ["", "true\nfalse\n"] {
            let mut control = world(source.into(), Format::Lines);
            let w = control.windows()[0];
            settle(&mut control);
            assert!(control.resize(w, (400.0, 30.0), 1.0));
            assert_eq!(settle(&mut control), 0);
            assert!(control.handler().app().seen.bounds.is_none());
            assert!(control.resize(w, (400.0, 300.5), 1.5));
            let follow = settle(&mut control);
            assert_eq!(follow, if source.is_empty() { 0 } else { 1 });
            let seen = &control.handler().app().seen;
            assert_eq!(seen.visible.len(), if source.is_empty() { 0 } else { 2 });
            if let Some(bounds) = seen.bounds {
                assert!((seen.tail.unwrap().h - (bounds.h - HEIGHT)).abs() < 0.001);
            }
        }
    }

    #[test]
    fn hidden_or_stale_revision_does_not_request_correction() {
        let mut script = world(flat_array(100), Format::Document);
        let window = script.windows()[0];
        settle(&mut script);
        script.handler_mut().app_mut().shown = false;
        assert!(script.resize(window, (400.0, 400.0), 1.0));
        assert_eq!(settle(&mut script), 0);
        assert!(script.handler().app().view.viewport.is_some());
        assert!(script.handler().app().seen.bounds.is_none());

        script.handler_mut().app_mut().shown = true;
        assert!(script.resize(window, (400.0, 400.0), 1.0));
        assert_eq!(settle(&mut script), 1);
        assert!(script.handler().app().seen.bounds.is_some());

        script.handler_mut().app_mut().revision = Revision(1, 1, 1, 2);
        assert!(script.resize(window, (400.0, 400.0), 1.0));
        assert_eq!(settle(&mut script), 0);
        assert!(script.handler().app().view.viewport.is_none());
        assert!(script.handler().app().seen.bounds.is_none());
    }
}
