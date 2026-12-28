//! The question panel, which takes the composer's place while the model
//! waits for an answer, as the old viewer's `question::composer`
//! (`ev-view/src/question.rs`, `session/asking.rs`).
//!
//! One query shows at a time. Its options are rows with a title, the
//! description, a "Suggested" mark for the recommended one, and a key
//! letter (A, B, C ...) that picks it; a single-choice query keeps one
//! pick, a multiple one toggles. The reader's own words for the query go
//! in the panel's field, which is not the message box: the message draft
//! stays where it was. "Next question" saves the words and moves on, and
//! the last step, "Send answers", sends `Command::Answer`. Back returns
//! to the query before with its picks and words as they were. The picks
//! and words are kept until the answer is accepted, so a failed
//! submission loses nothing.
//!
//! Keys, while an option or button has focus: a letter picks the option,
//! Left goes back. A single-choice letter pick gives Next (or Send) the
//! keyboard, so Enter then goes on; Enter on an option does the same. In
//! the field: Enter goes on, Esc returns focus to the options.

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState, Modifiers};
use ev_live::RequestId;
use ev_protocol::{Query, Question, Reply};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use crate::chrome::composer::who;
use crate::chrome::controls::{self, Button, Kind};
use crate::theme::{Styles, size, slots, space};

#[derive(Default, PartialEq, Eq)]
enum OptionFocus {
    #[default]
    None,
    Pending,
    Deferred,
}

/// What the reader chose so far for the question that waits.
#[derive(Default)]
pub struct Form {
    /// The question's id.
    question: String,
    /// The query on screen.
    step: usize,
    /// The chosen options of each query.
    picks: Vec<Vec<usize>>,
    /// The reader's own words for each query; the one on screen is in
    /// `field` until the step changes.
    texts: Vec<String>,
    /// The answer is on its way.
    pub sent: Option<RequestId>,
    /// The receipt arrived before the question left the journal view.
    accepted: bool,
    /// The failure of this form's last submission.
    pub(super) error: Option<String>,
    /// The words for the query on screen.
    pub field: TextFieldState,
    /// The reader asked for the message box while the question waits.
    pub message_mode: bool,
    /// Give the first option the keyboard at the next frame.
    focus_options: OptionFocus,
    /// A single-choice letter pick hands the keyboard to Next or Send,
    /// so Enter goes on with it instead of picking the option that had
    /// focus.
    focus_next: bool,
    /// The header's words for the step and count they were made for.
    head: (usize, usize, String),
    /// The titles of the suggested options, with their suffix, by step
    /// and option: made once, shared by `Arc`.
    suggested: rustc_hash::FxHashMap<(usize, usize), std::sync::Arc<str>>,
    /// The words of the query on screen, by its step.
    asked: Option<(usize, Asked)>,
    /// Where the keyboard is, as the last frame's nodes said.
    at: At,
}

/// The part of the panel that has the keyboard.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum At {
    #[default]
    Elsewhere,
    Field,
    Next,
}

/// A query's words as they show: its inline Markdown without the marks.
struct Asked {
    text: std::sync::Arc<str>,
    ranges: Vec<std::ops::Range<usize>>,
    runs: Vec<TextStyle>,
}

impl Asked {
    fn new(styles: &Styles, question: &str) -> Self {
        let question = question.trim();
        let Some((text, spans)) = ev_live::row::inline_paragraph(question) else {
            return Self {
                text: question.into(),
                ranges: Vec::new(),
                runs: Vec::new(),
            };
        };
        let mut asked = Self {
            ranges: Vec::with_capacity(spans.len()),
            runs: Vec::with_capacity(spans.len()),
            text,
        };
        for span in spans.iter() {
            let range = span.range.start as usize..span.range.end as usize;
            if range.start < range.end && asked.text.get(range.clone()).is_some() {
                asked.ranges.push(range);
                asked.runs.push(crate::feed::paint::text::span_style(
                    styles,
                    styles.row_title_new,
                    span.style,
                ));
            }
        }
        asked
    }
}

impl Form {
    /// keep the panel until the journal catches up. otherwise track
    /// recreates it and moves focus to the first option.
    pub(super) fn accept(&mut self) {
        self.sent = None;
        self.accepted = true;
        self.leave_keyboard();
        self.focus_next = false;
    }

    fn locked(&self) -> bool {
        self.sending() || self.accepted
    }

    pub(crate) fn question_id(&self) -> &str {
        &self.question
    }

    /// Follows which question is pending: a new one starts a new form,
    /// and the form of one that is gone is dropped (unless its answer
    /// is on its way).
    pub fn track(&mut self, question: Option<&Question>) {
        match question {
            Some(q) if q.id != self.question => {
                *self = Self {
                    question: q.id.clone(),
                    picks: vec![Vec::new(); q.questions.len()],
                    texts: vec![String::new(); q.questions.len()],
                    focus_options: OptionFocus::Pending,
                    ..Self::default()
                };
            }
            None if !self.question.is_empty() && self.sent.is_none() => *self = Self::default(),
            _ => {}
        }
    }

    /// Gives the first option the keyboard at the next frame.
    pub fn refocus(&mut self) {
        self.focus_options = OptionFocus::Pending;
    }

    /// Leaves the keyboard where it is when the options come on screen.
    pub(super) fn leave_keyboard(&mut self) {
        self.focus_options = OptionFocus::None;
    }

    /// The query on screen.
    pub fn step(&self) -> usize {
        self.step
    }

    /// The options picked for query `at`.
    pub fn picked(&self, at: usize) -> &[usize] {
        self.picks.get(at).map_or(&[], Vec::as_slice)
    }

    /// The words saved for query `at` (the one on screen is in `field`).
    pub fn text(&self, at: usize) -> &str {
        self.texts.get(at).map_or("", String::as_str)
    }

    /// Whether the answer is on its way.
    pub fn sending(&self) -> bool {
        self.sent.is_some()
    }

    /// Whether evicting the tab would discard an unsent answer.
    pub fn has_local_work(&self) -> bool {
        if self.accepted {
            return false;
        }
        !self.field.text().trim().is_empty()
            || self.picks.iter().any(|picks| !picks.is_empty())
            || self
                .texts
                .iter()
                .enumerate()
                // the field owns the current query; its saved copy may be stale
                .any(|(at, text)| at != self.step && !text.trim().is_empty())
    }

    /// Picks an option of the query on screen, or drops it when it is
    /// picked; a query with one answer keeps only the last pick.
    pub fn pick(&mut self, query: &Query, option: usize) {
        if option >= query.options.len() || self.locked() {
            return;
        }
        let Some(picks) = self.picks.get_mut(self.step) else {
            return;
        };
        if let Some(at) = picks.iter().position(|&p| p == option) {
            picks.remove(at);
        } else if query.multiple {
            picks.push(option);
            picks.sort_unstable();
        } else {
            *picks = vec![option];
        }
    }

    /// Picks as [`Form::pick`] does, for a letter key: a single-choice
    /// query then gives Next or Send the keyboard.
    pub fn pick_by_key(&mut self, query: &Query, option: usize) {
        self.pick(query, option);
        if !query.multiple && self.picked(self.step).contains(&option) {
            self.focus_next = true;
        }
    }

    /// Moves `delta` queries on or back, saving the words of the one on
    /// screen. Past the last query it returns the replies to send.
    pub fn go(&mut self, delta: isize, count: usize) -> Option<Vec<Reply>> {
        if self.locked() || self.step >= self.texts.len() {
            return None;
        }
        self.field.text().clone_into(&mut self.texts[self.step]);
        let next = self.step.checked_add_signed(delta)?;
        if next >= count {
            return Some(self.replies());
        }
        self.step = next;
        let words = self.texts[next].clone();
        self.field.set_text(&words);
        self.focus_options = OptionFocus::Pending;
        None
    }

    /// One reply per query, as the server takes them.
    pub fn replies(&self) -> Vec<Reply> {
        self.picks
            .iter()
            .zip(&self.texts)
            .map(|(options, text)| Reply {
                options: options.clone(),
                text: text.trim().to_owned(),
            })
            .collect()
    }
}

/// The key letter of option `index`: A for the first.
pub fn letter(index: usize) -> char {
    char::from(b'A' + u8::try_from(index).unwrap_or(25).min(25))
}

/// The option a typed character picks.
fn letter_option(typed: char) -> Option<usize> {
    typed
        .is_ascii_lowercase()
        .then(|| usize::from(typed as u8 - b'a'))
}

/// What the reader did in the panel in a frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// An option was clicked or its letter pressed.
    pub option: Option<usize>,
    /// The option came from its letter key.
    pub keyed: bool,
    /// Next (`1`) or Back (`-1`).
    pub step: Option<isize>,
    /// "Message mode" was clicked.
    pub message_mode: bool,
    /// The blocking question whose decline button was clicked.
    pub decline: Option<String>,
}

/// What the panel needs besides the form.
pub struct View<'a> {
    pub question: &'a Question,
    /// The message draft has text, which the footer says is kept.
    pub message_saved: bool,
    /// The error of the last submission.
    pub error: Option<&'a str>,
    /// Another client controls the session.
    pub controller: Option<&'a str>,
    /// The available height, for the context's cap.
    pub height: f32,
    /// Current width of the panel, including its padding.
    pub width: f32,
    /// A suspended Vim draft leaves the answer as the only available surface.
    pub allow_message_mode: bool,
}

fn question_tint(alpha: u8) -> Paint {
    Paint::Indexed {
        index: PaletteIndex(slots::QUESTION),
        alpha,
    }
}

/// Each question owns its controls across frames; a press on one
/// cannot become an answer to another question.
pub(super) fn panel_id(question: &str) -> Id {
    Id::within(Id::new("question"), Id::new(question))
}

/// Whether the focused node in the presented tree belongs to this panel.
pub(super) fn owns_focus(ui: &Ui, question_root: Id) -> bool {
    let geometry = ui.geometry();
    let mut node = ui.focused().and_then(|id| geometry.get(id));
    while let Some(at) = node {
        if at.id() == question_root {
            return true;
        }
        node = at.parent().and_then(|parent| geometry.node(parent));
    }
    false
}

/// Declares the panel and returns what the reader did.
// the parts of one panel, top to bottom
#[allow(clippy::too_many_lines)]
pub fn show(ui: &mut Ui, styles: &Styles, form: &mut Form, view: &View) -> Out {
    let mut out = Out::default();
    let Some(query) = view.question.questions.get(form.step) else {
        return out;
    };
    let t = ui.theme();
    let (caption, background) = (t.caption, t.background);
    let muted = caption;
    let faint = caption.with_paint(Paint::indexed(slots::FAINT));
    let question_ink = caption.with_paint(Paint::indexed(slots::QUESTION));
    let count = view.question.questions.len();
    let focused = form.at == At::Field;
    let padding = space::S12;
    let shell = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::all(padding))
        .fill(background)
        .border(1.0, question_tint(if focused { 140 } else { 77 }))
        .radius(8.0);
    let panel = panel_id(&view.question.id);
    let question_root = ui.scoped(panel);
    ui.container(panel, &shell, |ui| {
        if !ui.focus_requests_allowed() && form.focus_options == OptionFocus::Pending {
            form.focus_options = OptionFocus::Deferred;
        } else if ui.focus_requests_allowed() && form.focus_options == OptionFocus::Deferred {
            form.focus_options = OptionFocus::Pending;
            if owns_focus(ui, question_root) {
                form.focus_options = OptionFocus::None;
            }
        }
        // When inline actions would compete with the step count, give
        // the title its own line. Very narrow panes also stack the actions.
        // The actual pane width is known before declaring the frame.
        let width = (view.width - 2.0 * padding).max(0.0);
        let decline = !view.question.call_id.is_empty() && !form.locked();
        // Leave room for the full bundled-caption labels and padding, even
        // with the fixed-width shaper used by the scripted host.
        let action_room =
            if decline { 140.0 } else { 0.0 } + if view.allow_message_mode { 100.0 } else { 0.0 };
        let compact = width < 200.0 + action_room;
        let stack_actions = width < action_room;
        let head = if compact {
            Style::column().gap(space::S4)
        } else {
            Style::row().align(Align::Start, Align::Center)
        }
        .size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("head"), &head, |ui| {
            if (form.head.0, form.head.1) != (form.step, count) || form.head.2.is_empty() {
                form.head = (
                    form.step,
                    count,
                    if count == 1 {
                        "Answering question".to_owned()
                    } else {
                        format!("Answering question \u{b7} {} of {count}", form.step + 1)
                    },
                );
            }
            ui.label(Id::new("title"), &form.head.2, &question_ink, true);
            if !compact {
                let fill = Style::row().size(Sizing::GROW, Sizing::Fixed(1.0));
                ui.container(Id::new("fill"), &fill, |_| {});
            }
            let actions = if stack_actions {
                Style::column().width(Sizing::GROW).gap(space::S2)
            } else if compact {
                Style::row()
                    .width(Sizing::GROW)
                    .align(Align::End, Align::Center)
            } else {
                Style::row().align(Align::End, Align::Center)
            };
            let mut button = Style::row().padding(Edges::xy(4.0, 2.0)).radius(4.0);
            if stack_actions {
                button = button.width(Sizing::GROW);
            }
            ui.container(Id::new("actions"), &actions, |ui| {
                if decline {
                    let label = "Decline to answer";
                    if ui
                        .clickable(Id::new("decline"), Role::Button, label, &button, |ui, _| {
                            ui.label(Id::new("l"), label, &muted, stack_actions);
                        })
                        .clicked()
                    {
                        out.decline = Some(view.question.id.clone());
                    }
                }
                if view.allow_message_mode {
                    out.message_mode = ui
                        .clickable(
                            Id::new("message-mode"),
                            Role::Button,
                            "Message mode",
                            &button,
                            |ui, _| ui.label(Id::new("l"), "Message mode", &muted, stack_actions),
                        )
                        .clicked();
                }
            });
        });
        context(ui, styles, form, view, query, &mut out);
        // a rule, then the field for the reader's own words
        ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(12.0));
        let rule = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(1.0))
            .fill(ui.theme().border);
        ui.container(Id::new("rule"), &rule, |_| {});
        ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(12.0));
        let mut style = TextFieldStyle::from_theme(ui.theme());
        style.max_lines = 5;
        style.padding = Edges::default();
        style.fill = None;
        style.border = None;
        // no ring: the shell's border shows focus
        style.focus_border = Some((0.0, Paint::indexed(slots::QUESTION)));
        style.caret = Paint::indexed(slots::QUESTION);
        style.placeholder = (ui.theme().body).with_paint(Paint::indexed(ev_ui::slot::TEXT_DIM));
        if query.options.is_empty()
            && form.focus_options != OptionFocus::None
            && ui.focus_requests_allowed()
        {
            form.focus_options = OptionFocus::None;
            ui.focus(Id::new("answer"));
        }
        let was = std::mem::take(&mut form.at);
        if ui.focused() == Some(ui.scoped(Id::new("answer"))) {
            form.at = At::Field;
        }
        let field = ui.text_field(
            Id::new("answer"),
            &mut form.field,
            "Write an answer or add detail to your choice",
            &style,
        );
        if field.submitted {
            out.step = Some(1);
        }
        if field.escaped {
            form.focus_options = OptionFocus::Pending;
        }
        if let Some(error) = view.error.or(form.error.as_deref()) {
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(8.0));
            let danger = styles.small.with_paint(Paint::indexed(slots::FAILED));
            ui.label(Id::new("error"), error, &danger, true);
        }
        ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(12.0));
        actions(ui, styles, form, view, &faint, &mut out);
        if form.at != was {
            // the shell's border was declared before its field
            ui.request_frame();
        }
    });
    footer(ui, form, view, &muted);
    out
}

/// The query, its hint, what to do, and the options; it scrolls when the
/// window is short.
fn context(
    ui: &mut Ui,
    styles: &Styles,
    form: &mut Form,
    view: &View,
    query: &Query,
    out: &mut Out,
) {
    let caption = ui.theme().caption;
    let cap = (view.height * 0.32).clamp(100.0, 260.0);
    let scroll = Style::column().size(Sizing::GROW, Sizing::fit(0.0, cap));
    ui.scroll(Id::new("context"), &scroll, |ui| {
        let column = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("body"), &column, |ui| {
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(8.0));
            if form
                .asked
                .as_ref()
                .is_none_or(|(step, _)| *step != form.step)
            {
                form.asked = Some((form.step, Asked::new(styles, &query.question)));
            }
            if let Some((_, asked)) = &form.asked {
                ui.label_styled(
                    Id::new("question"),
                    &asked.text,
                    &styles.row_title_new,
                    (&asked.ranges, &asked.runs),
                    true,
                );
            }
            if !query.hint.trim().is_empty() {
                ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(4.0));
                ui.label(Id::new("hint"), query.hint.trim(), &styles.small, true);
            }
            if !query.options.is_empty() {
                ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(8.0));
                let how = if query.multiple {
                    "Choose any, or write your own answer"
                } else {
                    "Choose one, or write your own answer"
                };
                ui.label(Id::new("how"), how, &caption, false);
                ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(8.0));
            }
            let options = Style::column().size(Sizing::GROW, Sizing::FIT).gap(4.0);
            ui.container(Id::new("options"), &options, |ui| {
                for (index, option) in query.options.iter().enumerate() {
                    let picked = form.picked(form.step).contains(&index);
                    if option_row(ui, styles, index, option, picked, form) {
                        out.option = Some(index);
                    }
                    keys_on(
                        ui,
                        Id::new("option").with(index as u64),
                        query.options.len(),
                        out,
                    );
                    // one answer: Enter takes this option, then goes on
                    if !query.multiple && entered(ui, Id::new("option").with(index as u64)) {
                        if picked {
                            (out.option, out.step) = (None, Some(1));
                        } else {
                            (out.option, out.keyed) = (Some(index), true);
                        }
                    }
                }
            });
        });
    });
}

/// Whether Enter was pressed on the node `id` (declared in the scope the
/// caller is in).
fn entered(ui: &Ui, id: Id) -> bool {
    let id = ui.scoped(id);
    ui.events().any(|e| {
        e.target == Some(id)
            && matches!(&e.event, Event::Key(k) if k.state == KeyState::Down
                && k.key == Key::Enter
                && k.modifiers == Modifiers::default())
    })
}

/// What a key pressed on the node `id` (declared in the scope the caller is
/// in) means to the form: a letter picks, Left goes back.
fn keys_on(ui: &Ui, id: Id, options: usize, out: &mut Out) {
    let id = ui.scoped(id);
    for e in ui.events().filter(|e| e.target == Some(id)) {
        let Event::Key(k) = &e.event else {
            continue;
        };
        if k.state != KeyState::Down || k.modifiers != Modifiers::default() {
            continue;
        }
        match k.key {
            Key::Left => out.step = Some(-1),
            Key::Char { typed, .. } => {
                if let Some(at) = letter_option(typed)
                    && at < options
                {
                    out.option = Some(at);
                    out.keyed = true;
                }
            }
            _ => {}
        }
    }
}

/// An option: title and description left, its key letter right.
fn option_row(
    ui: &mut Ui,
    styles: &Styles,
    index: usize,
    option: &ev_protocol::QueryOption,
    picked: bool,
    form: &mut Form,
) -> bool {
    let caption = ui.theme().caption;
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(12.0, 6.0))
        .radius(8.0)
        .align(Align::Start, Align::Center);
    if picked {
        style = style.fill(question_tint(20));
    }
    let step = form.step;
    let suggested = option.recommended.then(|| {
        std::sync::Arc::clone(
            form.suggested
                .entry((step, index))
                .or_insert_with(|| format!("{} \u{b7} Suggested", option.title.trim()).into()),
        )
    });
    let title: &str = suggested.as_deref().unwrap_or_else(|| option.title.trim());
    let id = Id::new("option").with(index as u64);
    if form.focus_options != OptionFocus::None && index == 0 && ui.focus_requests_allowed() {
        form.focus_options = OptionFocus::None;
        ui.focus(id);
    }
    ui.clickable(id, Role::Button, title, &style, |ui, _| {
        let text = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("text"), &text, |ui| {
            ui.label(Id::new("title"), title, &styles.body, true);
            if !option.description.trim().is_empty() {
                let faint = caption.with_paint(Paint::indexed(slots::FAINT));
                ui.label(Id::new("desc"), option.description.trim(), &faint, true);
            }
        });
        ui.spacer(Sizing::Fixed(12.0), Sizing::Fixed(1.0));
        let mut key = Style::row()
            .size(Sizing::Fixed(18.0), Sizing::Fixed(18.0))
            .radius(4.0)
            .align(Align::Center, Align::Center);
        let ink = if picked {
            key = key.fill(Paint::indexed(slots::QUESTION));
            Paint::indexed(ev_ui::slot::RAISED)
        } else {
            key = key.border(1.0, ui.theme().border);
            Paint::indexed(slots::FAINT)
        };
        let small = TextStyle {
            size: 11.0,
            line_height: 14.0,
            paint: ink,
            ..caption
        };
        ui.container(Id::new("key"), &key, |ui| {
            let mut letter_buf = [0u8; 4];
            ui.label(
                Id::new("letter"),
                letter(index).encode_utf8(&mut letter_buf),
                &small,
                false,
            );
        });
    })
    .clicked()
}

/// The note, Back and the primary button.
fn actions(
    ui: &mut Ui,
    styles: &Styles,
    form: &mut Form,
    view: &View,
    faint: &TextStyle,
    out: &mut Out,
) {
    let count = view.question.questions.len();
    let options = view
        .question
        .questions
        .get(form.step)
        .map_or(0, |q| q.options.len());
    let last = form.step + 1 >= count;
    let locked = form.locked();
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("actions"), &row, |ui| {
        let note = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("note"), &note, |ui| {
            let text = if form.accepted {
                None
            } else if locked {
                Some("Sending".to_owned())
            } else {
                view.controller
                    .map(|c| format!("Answering takes control from {}", who(c)))
            };
            if let Some(text) = text {
                ui.label_truncated(Id::new("l"), &text, faint);
            }
        });
        let medium = styles.row_title_new;
        let button = Style::row()
            .padding(Edges::xy(12.0, 4.0))
            .radius(6.0)
            .align(Align::Center, Align::Center);
        let small = TextStyle {
            size: 12.0,
            line_height: 16.0,
            ..medium
        };
        if form.step > 0 {
            let muted = small.with_paint(Paint::indexed(ev_ui::slot::TEXT_DIM));
            let r = ui.clickable(Id::new("back"), Role::Button, "Back", &button, |ui, _| {
                ui.label(Id::new("l"), "Back", &muted, false);
            });
            if r.clicked() && !locked {
                out.step = Some(-1);
            }
            keys_on(ui, Id::new("back"), options, out);
            ui.spacer(Sizing::Fixed(4.0), Sizing::Fixed(1.0));
        }
        let label = if form.accepted {
            "Sent"
        } else if locked {
            "Sending\u{2026}"
        } else if last && count == 1 {
            "Send answer"
        } else if last {
            "Send answers"
        } else {
            "Next question"
        };
        if form.focus_next && ui.focus_requests_allowed() {
            form.focus_next = false;
            ui.focus(Id::new("next"));
        }
        if controls::button(
            ui,
            styles,
            None,
            Id::new("next"),
            Button::new(Kind::Question, label).enabled(!locked),
        ) {
            out.step = Some(1);
        }
        if ui.focused() == Some(ui.scoped(Id::new("next"))) {
            form.at = At::Next;
        }
        keys_on(ui, Id::new("next"), options, out);
    });
}

/// Under the shell: what the message box keeps and which keys do what.
fn footer(ui: &mut Ui, form: &Form, view: &View, muted: &TextStyle) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S8)
        .padding(Edges {
            left: 0.0,
            top: 8.0,
            right: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    ui.container(Id::new("footer"), &row, |ui| {
        if view.message_saved {
            ui.label(Id::new("left"), "Message draft preserved", muted, false);
        }
        let fill = Style::row().size(Sizing::GROW, Sizing::Fixed(1.0));
        ui.container(Id::new("fill"), &fill, |_| {});
        // Enter on an option takes it; anywhere else it goes on
        let chooses = form.at == At::Elsewhere
            && view.question.questions.get(form.step).is_some_and(|query| {
                !query.options.is_empty() && (query.multiple || form.picked(form.step).is_empty())
            });
        let right = match (form.at == At::Field, chooses, cfg!(target_os = "macos")) {
            (true, _, true) => "↩ to continue \u{b7} ⎋ for option shortcuts",
            (true, _, false) => "Enter to continue \u{b7} Esc for option shortcuts",
            (false, true, true) => "↩ to choose \u{b7} click the field to write an answer",
            (false, true, false) => "Enter to choose \u{b7} click the field to write an answer",
            (false, false, true) => "↩ to continue \u{b7} click the field to write an answer",
            (false, false, false) => "Enter to continue \u{b7} click the field to write an answer",
        };
        ui.label(Id::new("right"), right, muted, true);
    });
}

/// The width of the column the panel sits in.
pub fn column() -> Style {
    Style::column().size(Sizing::grow_between(0.0, size::MEASURE), Sizing::FIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> Question {
        serde_json::from_value(serde_json::json!({"id":"q1","call_id":"c1","questions":[
            {"question":"Which?","options":[{"title":"A"},{"title":"B"},{"title":"C"}]},
            {"question":"Which more?","multiple":true,"options":[{"title":"X"},{"title":"Y"}]}
        ]}))
        .expect("a question")
    }

    #[test]
    fn a_single_choice_keeps_the_last_pick_and_a_second_click_drops_it() {
        let q = question();
        let mut form = Form::default();
        form.track(Some(&q));
        form.pick(&q.questions[0], 0);
        form.pick(&q.questions[0], 2);
        assert_eq!(form.picked(0), [2]);
        form.pick(&q.questions[0], 2);
        assert_eq!(form.picked(0).len(), 0);
        form.pick(&q.questions[0], 9);
        assert!(form.picked(0).is_empty(), "no such option");
    }

    #[test]
    fn a_multiple_choice_toggles_and_keeps_the_order() {
        let q = question();
        let mut form = Form::default();
        form.track(Some(&q));
        form.go(1, 2);
        form.pick(&q.questions[1], 1);
        form.pick(&q.questions[1], 0);
        assert_eq!(form.picked(1), [0, 1]);
        form.pick(&q.questions[1], 0);
        assert_eq!(form.picked(1), [1]);
    }

    #[test]
    fn going_on_and_back_keeps_picks_and_words_and_the_last_step_returns_the_replies() {
        let q = question();
        let mut form = Form::default();
        form.track(Some(&q));
        form.pick(&q.questions[0], 1);
        form.field.set_text("because");
        assert_eq!(form.go(1, 2), None);
        assert_eq!(form.step(), 1);
        assert_eq!(form.field.text(), "", "the next query has its own words");
        form.pick(&q.questions[1], 0);
        form.field.set_text("  and more ");
        // back restores the first query's words and pick
        assert_eq!(form.go(-1, 2), None);
        assert_eq!(form.field.text(), "because");
        assert_eq!(form.picked(0), [1]);
        assert_eq!(form.go(1, 2), None);
        assert_eq!(form.field.text().trim(), "and more");
        let replies = form.go(1, 2).expect("the last step sends");
        assert_eq!(
            replies,
            [
                Reply {
                    options: vec![1],
                    text: "because".into()
                },
                Reply {
                    options: vec![0],
                    text: "and more".into()
                }
            ]
        );
        // there is nothing before the first query
        let mut fresh = Form::default();
        fresh.track(Some(&q));
        assert_eq!(fresh.go(-1, 2), None);
        assert_eq!(fresh.step(), 0);
    }

    #[test]
    fn letters_name_the_options() {
        assert_eq!(letter(0), 'A');
        assert_eq!(letter(2), 'C');
        assert_eq!(letter_option('a'), Some(0));
        assert_eq!(letter_option('c'), Some(2));
        assert_eq!(letter_option('A'), None);
        assert_eq!(letter_option('1'), None);
    }

    #[test]
    fn an_accepted_answer_stays_visible_but_cannot_be_sent_twice() {
        let mut q = question();
        let mut form = Form::default();
        form.track(Some(&q));
        form.pick(&q.questions[0], 1);
        form.go(1, 2);
        form.accept();
        form.track(Some(&q));
        assert!(!form.has_local_work());
        assert_eq!(form.step(), 1);
        assert_eq!(form.picked(0), [1]);
        form.pick(&q.questions[1], 0);
        assert_eq!(form.picked(1).len(), 0);
        assert_eq!(form.go(1, 2), None);

        q.id = "q2".into();
        form.track(Some(&q));
        form.pick(&q.questions[0], 0);
        assert_eq!(form.picked(0), [0]);
        assert!(form.has_local_work());
    }

    #[test]
    fn a_new_question_starts_a_new_form() {
        let q = question();
        let mut form = Form::default();
        form.track(Some(&q));
        form.pick(&q.questions[0], 0);
        let mut other = q.clone();
        other.id = "q2".into();
        form.track(Some(&other));
        assert_eq!(form.picked(0).len(), 0);
    }
}
