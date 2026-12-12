//! Insert a path from the attached workspace without replacing the parked draft.
use std::sync::{Arc, Weak};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr as _;

use super::{Draft, Failure, Lane, Ui, Update, files::FileMatches};

enum Stage {
    Query,
    Loading(Arc<()>),
    Matches(FileMatches, usize),
    Notice,
}

pub(super) struct Picker {
    pub(super) line: Draft,
    // the match or notice replaces the editable query until Ctrl-T.
    query: Draft,
    label: String,
    stage: Stage,
}

impl Picker {
    fn new(pod: bool) -> Self {
        Self {
            line: Draft::default(),
            query: Draft::default(),
            label: if pod { "file (pod)> " } else { "file> " }.into(),
            stage: Stage::Query,
        }
    }

    pub(super) fn hint(&self, columns: usize) -> &'static str {
        let hints: &[&str] = match &self.stage {
            Stage::Query => &[
                "Enter searches · Esc cancels",
                "Enter search · Esc",
                "Enter search",
            ],
            Stage::Matches(found, _) if found.paths.len() == 1 => &[
                "Enter insert · ←/→ inspect · Ctrl-T edit query · Esc cancel",
                "Enter insert · Ctrl-T edit query · Esc cancel",
                "Enter insert · Ctrl-T edit query",
                "Enter insert · Ctrl-T refine",
                "Enter insert",
            ],
            Stage::Matches(..) => &[
                "Enter insert · ↑/↓ select · ←/→ inspect · Ctrl-T edit query · Esc cancel",
                "Enter insert · ↑/↓ select · Ctrl-T refine · Esc",
                "Enter insert · ↑/↓ · Ctrl-T query",
                "Enter insert · Ctrl-T refine",
                "Enter insert",
            ],
            Stage::Loading(_) | Stage::Notice => &[
                "Ctrl-T edit query · Esc returns to the draft",
                "Ctrl-T edit query · Esc cancel",
                "Ctrl-T edit · Esc",
                "Ctrl-T edit",
            ],
        };
        hints
            .iter()
            .copied()
            .find(|hint| hint.width() <= columns.saturating_sub(3))
            .unwrap_or("")
    }

    pub(super) fn layout(&self, columns: usize, rows: u16) -> super::editor::Layout {
        // keep the position visible even in a one-row pane, where there is no status.
        let room = columns
            .saturating_sub(3)
            .max(1)
            .min(columns.saturating_sub(1));
        let mut label = if self.label.len() <= room {
            self.label.clone()
        } else if let Stage::Matches(found, index) = &self.stage {
            let more = if found.count > found.paths.len() {
                "+"
            } else {
                ""
            };
            format!("{}/{}{more}> ", index + 1, found.paths.len())
        } else {
            "f> ".into()
        };
        // all picker labels are ASCII.
        label.truncate(room);
        super::editor::Layout::with_label(
            &self.line,
            label,
            self.hint(columns),
            columns,
            rows,
            matches!(self.stage, Stage::Query | Stage::Matches(..)),
        )
    }

    pub(super) fn paste(&mut self, text: &str) {
        if matches!(self.stage, Stage::Query) {
            self.line.insert(text);
        }
    }

    fn notice(&mut self, text: &str) {
        self.stage = Stage::Notice;
        let mut printable = String::new();
        super::files::push_escaped(&mut printable, text);
        self.line = Draft::excerpt(&printable, 0);
    }

    fn show_match(&mut self, pod: bool) {
        if let Stage::Matches(found, index) = &self.stage {
            let shown = found.paths.len();
            self.label = format!("{}/{shown}", index + 1);
            if shown < found.count {
                self.label.push('+');
            }
            if found.partial {
                self.label.push_str(" partial");
            }
            if pod {
                self.label.push_str(" pod");
            }
            self.label.push_str("> ");
            self.line.set(&found.paths[*index]);
        }
    }
}

impl Ui<'_> {
    pub(super) fn cancel_file_picker(&mut self) {
        if self.file_picker.take().is_some() {
            // input already read for the picker cannot edit a newly exposed prompt.
            self.painted_prompt.picker_cancelled();
        }
    }

    pub(super) fn file_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if ctrl && key.code == KeyCode::Char('z') {
            return false;
        }
        let Some(mut picker) = self.file_picker.take() else {
            if ctrl && key.code == KeyCode::Char('t') {
                if self.search.is_none() && self.search_blocked().is_none() {
                    self.file_picker = Some(Picker::new(self.session.pod.is_some()));
                    self.painted_prompt.picker_changed();
                }
                return true;
            }
            return false;
        };
        if key.code == KeyCode::Esc || ctrl && key.code == KeyCode::Char('c') {
            self.painted_prompt.picker_changed();
            return true;
        }
        match (&mut picker.stage, key.code) {
            (stage, KeyCode::Char('t')) if ctrl => {
                if !matches!(stage, Stage::Query) {
                    // dropping the loading ticket also rejects a late result.
                    picker = Picker {
                        line: picker.query,
                        ..Picker::new(self.session.pod.is_some())
                    };
                    self.painted_prompt.picker_changed();
                }
            }
            (Stage::Query, KeyCode::Enter) if key.modifiers.is_empty() => {
                let phrase = picker.line.trim().to_owned();
                if !phrase.is_empty() {
                    picker.query = std::mem::take(&mut picker.line);
                    self.request_file_matches(&mut picker, phrase);
                    self.painted_prompt.picker_changed();
                }
            }
            (Stage::Query, _) => picker.line.edit_with_cut(key, &mut self.last_cut),
            (Stage::Matches(_, _), KeyCode::Enter) if key.modifiers.is_empty() => {
                self.draft.insert(&picker.line);
                self.painted_prompt.picker_changed();
                return true;
            }
            (Stage::Matches(..), KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End) => {
                // further motion can arrive together; accepting waits for the visible excerpt.
                picker.line.edit_with_cut(key, &mut self.last_cut);
                self.painted_prompt.picker_view_changed();
            }
            (Stage::Matches(found, index), KeyCode::Up | KeyCode::Down) => {
                let next = if key.code == KeyCode::Up {
                    index.saturating_sub(1)
                } else {
                    (*index + 1).min(found.paths.len() - 1)
                };
                if next != *index {
                    *index = next;
                    picker.show_match(self.session.pod.is_some());
                    self.painted_prompt.picker_changed();
                }
            }
            _ => {}
        }
        self.file_picker = Some(picker);
        true
    }

    fn request_file_matches(&self, picker: &mut Picker, phrase: String) {
        let id = Arc::new(());
        let ticket = Arc::downgrade(&id);
        let report = self.reporter();
        if self
            .schedule(Lane::Normal, Failure::Report, move |client, session| {
                if ticket.strong_count() > 0 {
                    let result = client
                        .all_files(&session)
                        .map(|files| FileMatches::new(&phrase, files));
                    report(Update::FileMatches(ticket, result.map_err(Into::into)));
                }
                Ok(None)
            })
            .is_err()
        {
            picker.notice("request queue is full");
        } else {
            picker.line.set("searching…");
            picker.stage = Stage::Loading(id);
        }
    }

    pub(super) fn file_matches(&mut self, ticket: &Weak<()>, result: crate::Result<FileMatches>) {
        let Some(picker) = self.file_picker.as_mut() else {
            return;
        };
        if !matches!(&picker.stage, Stage::Loading(id) if ticket.ptr_eq(&Arc::downgrade(id))) {
            return;
        }
        match result {
            Ok(found) if found.paths.is_empty() => picker.notice(if found.partial {
                "no matches in partial workspace listing"
            } else {
                "no matching paths"
            }),
            Ok(found) => {
                picker.stage = Stage::Matches(found, 0);
                picker.show_match(self.session.pod.is_some());
            }
            Err(error) => picker.notice(&format!("workspace files unavailable: {error}")),
        }
        self.painted_prompt.picker_changed();
    }
}
