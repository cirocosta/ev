//! JSON preview is an opt-in view of the file editor, never a second editor.

mod model;

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use ev_draw::color::Paint;
use ev_edit::buffer::Snapshot;
use ev_edit::doc::Document;
use ev_host::Waker;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::chrome::page_shell::typed;
use crate::theme::{Styles, Type, role};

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
                        notice: Some("Could not prepare JSON preview. The full text is in Edit."),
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
    assert!(model.notice.unwrap().contains("2.5 MiB"));
}

#[derive(Default)]
pub(crate) struct View {
    revision: Option<Revision>,
    model: Model,
    folded: Vec<bool>,
    visible: Vec<usize>,
    reset_scroll: bool,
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
    pub(crate) fn show(&mut self, ui: &mut Ui, styles: &Styles, revision: Revision) {
        if !self.current(revision) {
            notice(ui, styles, "Preparing JSON preview…");
            return;
        }
        if let Some(message) = self.model.notice {
            notice(ui, styles, message);
        }
        if self.visible.is_empty() {
            return;
        }
        let scroll = Id::new("json-rows");
        if std::mem::take(&mut self.reset_scroll) {
            ui.set_scroll_offset(scroll, 0.0);
        }
        let viewport = ui.rect(scroll).map_or(ui.input().size.h, |rect| rect.h);
        let y = ui.scroll_offset_of(scroll);
        let start = ((y / HEIGHT) as usize)
            .saturating_sub(4)
            .min(self.visible.len());
        let end = (((y + viewport) / HEIGHT).ceil() as usize)
            .saturating_add(4)
            .min(self.visible.len());
        let mut toggle = None;
        ui.scroll(scroll, &Style::column().grow(), |ui| {
            skip(ui, start);
            for &i in &self.visible[start..end] {
                if row(ui, styles, &self.model, i, self.folded[i]) {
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
}

const HEIGHT: f32 = 24.0;
const MAX_ROW_BYTES: usize = 512;

#[allow(clippy::cast_precision_loss)] // row count is capped at 10,000
fn skip(ui: &mut Ui, n: usize) {
    if n != 0 {
        ui.spacer(Sizing::Fixed(0.0), Sizing::Fixed(n as f32 * HEIGHT));
    }
}

fn notice(ui: &mut Ui, styles: &Styles, message: &str) {
    ui.label(
        Id::new("json-notice"),
        message,
        &typed(styles, Type::UI, role::TEXT_2),
        true,
    );
}

fn row(ui: &mut Ui, styles: &Styles, model: &Model, i: usize, folded: bool) -> bool {
    let row = &model.rows[i];
    let id = Id::new("json-row").with(i as u64);
    let style = Style::row()
        .height(Sizing::Fixed(HEIGHT))
        .padding(Edges {
            left: 8.0 + f32::from(row.depth) * 12.0,
            ..Edges::default()
        })
        .align(Align::Start, Align::Center)
        .clip();
    if row.end.is_some() {
        let (action, icon) = if folded {
            ("Expand", "▸")
        } else {
            ("Collapse", "▾")
        };
        let label = if row.text(&model.source) == "{" {
            if folded {
                "Expand object"
            } else {
                "Collapse object"
            }
        } else if folded {
            "Expand array"
        } else {
            "Collapse array"
        };
        ui.control(id, Role::Button, label, &style, |ui, state| {
            let ink = if state.focused {
                role::BLUE
            } else {
                role::TEXT_2
            };
            ui.label(
                Id::new(action),
                icon,
                &typed(styles, Type::MONO, ink),
                false,
            );
            row_text(ui, styles, model, row, folded);
        })
        .clicked
    } else {
        ui.container(id, &style, |ui| {
            ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(0.0));
            row_text(ui, styles, model, row, false);
        });
        false
    }
}

fn row_text(ui: &mut Ui, styles: &Styles, model: &Model, row: &Row, folded: bool) {
    let key = row.key.as_ref().map(|span| &model.source[span.clone()]);
    let text = row.text(&model.source);
    let label = |ui: &mut Ui, id, text, ink| {
        ui.label(Id::new(id), text, &typed(styles, Type::MONO, ink), false);
    };
    if text.len() + key.map_or(0, str::len) > MAX_ROW_BYTES {
        label(ui, "long", "Overlong row — see Edit", role::TEXT_2);
        return;
    }
    if let Some(key) = key {
        label(ui, "key", key, role::BLUE);
        label(ui, "colon", ": ", role::TEXT);
    }
    let ink = match (&row.body, text.as_bytes().first()) {
        (Body::Error(_), _) => role::DANGER,
        (Body::Token(_), Some(b'"')) => role::SUCCESS,
        (Body::Token(_), Some(b't' | b'f' | b'n')) => role::QUESTION,
        (Body::Token(_), _) => role::ACCENT,
        _ => role::TEXT,
    };
    let (text, comma) = if let Some(end) = row.end.filter(|_| folded) {
        (
            if text == "{" { "{…}" } else { "[…]" },
            model.rows[end - 1].comma,
        )
    } else {
        (text, row.comma)
    };
    label(ui, "value", text, ink);
    if comma {
        label(ui, "comma", ",", role::TEXT);
    }
}

pub(crate) fn toggle(ui: &mut Ui, styles: &Styles, preview: bool) -> bool {
    let toolbar = Style::row()
        .padding(Edges::xy(8.0, 4.0))
        .fill(Paint::indexed(role::BG_SIDE));
    let mut clicked = false;
    ui.container(Id::new("json-toolbar"), &toolbar, |ui| {
        clicked = crate::chrome::start::button(
            ui,
            styles,
            Id::new("json-toggle"),
            if preview { "Edit" } else { "Preview" },
            false,
        );
        if preview {
            ui.label_truncated(
                Id::new("json-policy"),
                "Long rows may be clipped; see Edit for full text.",
                &typed(styles, Type::UI, role::TEXT_2),
            );
        }
    });
    clicked
}
