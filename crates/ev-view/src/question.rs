//! The questions the model asks the reader: a form, one question at a
//! time, while they wait, and one line once they are answered.

mod context;
pub use context::{ContextPanel, QuestionContext, context};

use ev_gui::{
    AnyElement, Div, ElementId, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    ParentElement, Styled, div, prelude::*, px,
};
use ev_protocol::{Answer, Query, Question, Reply};

use crate::cards::{self, clickable};
use crate::editor::Editor;
use crate::icons::{self, Icon};
use crate::session::{Key, SessionView};
use crate::theme;

/// What the reader chose so far for the question that waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub id: String,
    /// The question on screen.
    pub step: usize,
    /// The chosen options of each question.
    pub picks: Vec<Vec<usize>>,
    /// The reader's own words for each question.
    pub texts: Vec<String>,
    /// The answer is on its way.
    pub sending: bool,
}

impl Draft {
    pub fn new(question: &Question) -> Self {
        let n = question.questions.len();
        Self {
            id: question.id.clone(),
            step: 0,
            picks: vec![Vec::new(); n],
            texts: vec![String::new(); n],
            sending: false,
        }
    }

    /// Picks an option of the question on screen, or drops it when it is
    /// picked; a question with one answer keeps only the last pick.
    pub fn pick(&mut self, query: &Query, option: usize) {
        if option >= query.options.len() {
            return;
        }
        let picks = &mut self.picks[self.step];
        if let Some(at) = picks.iter().position(|&p| p == option) {
            picks.remove(at);
        } else if query.multiple {
            picks.push(option);
            picks.sort_unstable();
        } else {
            *picks = vec![option];
        }
    }

    /// One reply per question, as the server takes them.
    pub fn replies(&self) -> Vec<Reply> {
        self.picks
            .iter()
            .zip(&self.texts)
            .map(|(options, text)| Reply {
                options: options.clone(),
                text: text.trim().to_string(),
            })
            .collect()
    }
}

/// The answer to the question that waits, as the reader writes it.
pub struct Asking {
    pub draft: Option<Draft>,
    /// The reader's own words for the question on screen.
    pub editor: Entity<Editor>,
    /// Holds the keys of the form: letters pick, Enter goes on.
    pub focus: FocusHandle,
    /// The form takes the keys at the next frame.
    pub take_focus: bool,
    /// the question uses the bottom composer; message text stays in its own buffer.
    pub active: bool,
}

impl Asking {
    pub fn new<T>(cx: &mut ev_gui::Context<T>) -> Self {
        Self {
            draft: None,
            editor: cx.new(|cx| {
                Editor::new("Write an answer or add detail to your choice", cx).composer()
            }),
            focus: cx.focus_handle(),
            take_focus: false,
            active: false,
        }
    }

    /// Gives the form the keys when it asked for them.
    pub fn focus_now(&mut self, window: &mut ev_gui::Window) {
        if std::mem::take(&mut self.take_focus) {
            window.focus(&self.focus);
        }
    }
}

/// The option a letter key picks: A for the first.
pub fn letter_option(key: &str) -> Option<usize> {
    let [c] = key.as_bytes() else { return None };
    c.is_ascii_lowercase().then(|| usize::from(c - b'a'))
}

fn letter(index: usize) -> String {
    char::from(b'A' + u8::try_from(index).unwrap_or(25).min(25)).to_string()
}

/// The parts of the view a waiting question's form uses.
pub struct Form<'a> {
    pub draft: &'a Draft,
    pub editor: &'a Entity<Editor>,
    pub focus: &'a FocusHandle,
    pub notice: Option<&'a str>,
}

/// A waiting question. Without a form, as in a child's transcript or a
/// closed session, it only says that it waits.
pub fn waiting(question: &Question, can_answer: bool, view: &Entity<SessionView>) -> AnyElement {
    if !can_answer {
        return line(question, "Waiting for an answer", theme::link()).into_any_element();
    }
    let view = view.clone();
    clickable(ElementId::Name(
        format!("answer-question-{}", question.id).into(),
    ))
    .on_click(move |_, _, cx| view.update(cx, |view, cx| view.answer_mode(true, cx)))
    .child(line(question, "Answer in composer", theme::link()))
    .into_any_element()
}

/// The same input shell as message, search and plan, with question context above it.
pub fn composer(
    question: &Question,
    form: &Form,
    view: &Entity<SessionView>,
    message_saved: bool,
    height: f32,
    window: &ev_gui::Window,
    cx: &ev_gui::App,
) -> AnyElement {
    use crate::composer::{Mode, center, input_row};
    use ev_gui::Focusable as _;
    let draft = form.draft;
    let Some(query) = question.questions.get(draft.step) else {
        return div().into_any_element();
    };
    let message = view.clone();
    let header = div()
        .flex()
        .flex_wrap()
        .gap_2()
        .items_center()
        .justify_between()
        .child(div().text_xs().text_color(theme::link()).child(format!(
            "Answering question · {} of {}",
            draft.step + 1,
            question.questions.len()
        )))
        .child(
            clickable("question-message-mode")
                .text_xs()
                .text_color(theme::muted())
                .hover(|s| s.text_color(theme::text()))
                .on_click(move |_, _, cx| {
                    message.update(cx, |view, cx| view.answer_mode(false, cx));
                })
                .child("Message mode"),
        );
    let context = composer_context(query, draft, view, height);
    let focused =
        form.editor.read(cx).focus_handle(cx).is_focused(window) || form.focus.is_focused(window);
    let shell = composer_keys(Mode::Answer.shell(focused), form.focus, view)
        .debug_selector(|| "question-composer".into())
        .child(header)
        .child(context)
        .child(
            div()
                .mt_3()
                .pt_3()
                .border_t_1()
                .border_color(theme::border())
                .child(input_row(
                    form.editor,
                    Mode::Answer,
                    (height * 0.18).clamp(66., 160.),
                    cx,
                )),
        )
        .children(form.notice.map(|notice| {
            div()
                .mt_2()
                .text_sm()
                .text_color(theme::danger())
                .child(notice.to_owned())
        }))
        .child(actions(question, form, view));
    center(
        div()
            .debug_selector(|| "question-column".into())
            .w_full()
            .max_w(px(theme::READING_MEASURE))
            .flex()
            .flex_col()
            .child(shell)
            .child(
                div()
                    .debug_selector(|| "question-footer".into())
                    .mt_2()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(if message_saved {
                        "Message draft preserved"
                    } else {
                        "Answering question"
                    })
                    .child(
                        crate::shortcuts::hints::key("composer.send", cx).map_or_else(
                            || "Click the button to continue".to_owned(),
                            |key| {
                                let escape = crate::shortcuts::hints::key("composer.interrupt", cx)
                                    .map(|escape| {
                                        let target = if form.focus.is_focused(window) {
                                            "to write an answer"
                                        } else {
                                            "for option shortcuts"
                                        };
                                        format!(" · {escape} {target}")
                                    })
                                    .unwrap_or_default();
                                format!("{key} to continue{escape}")
                            },
                        ),
                    ),
            ),
    )
}

/// option focus uses the same configurable submit action as the text editor.
fn composer_keys(shell: Div, focus: &FocusHandle, view: &Entity<SessionView>) -> Div {
    let keys = view.clone();
    let key_focus = focus.clone();
    let submit = view.clone();
    let submit_focus = focus.clone();
    let write = view.clone();
    let write_focus = focus.clone();
    shell
        .track_focus(focus)
        .key_context("Editor Composer")
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if key_focus.is_focused(window) {
                keys.update(cx, |view, cx| view.question_key(event, cx));
            }
        })
        .on_action(move |_: &crate::editor::Send, window, cx| {
            if submit_focus.is_focused(window) {
                submit.update(cx, |view, cx| view.question_step(1, cx));
            }
        })
        .on_action(move |_: &crate::editor::Interrupt, window, cx| {
            if write_focus.is_focused(window) {
                write.read(cx).focus_box(window, cx);
            }
        })
}

fn composer_context(
    query: &ev_protocol::Query,
    draft: &Draft,
    view: &Entity<SessionView>,
    height: f32,
) -> impl IntoElement {
    let options =
        div()
            .mt_2()
            .flex()
            .flex_col()
            .gap_1()
            .children(query.options.iter().enumerate().map(|(index, option)| {
                option_row(
                    (&draft.id, draft.step, index),
                    option,
                    draft.picks[draft.step].contains(&index),
                    view,
                )
            }));
    div()
        .id("question-context")
        .debug_selector(|| "question-context".into())
        .w_full()
        .min_w_0()
        .max_h(px((height * 0.32).clamp(100., 260.)))
        .overflow_y_scroll()
        .child(
            div()
                .mt_2()
                .font_weight(FontWeight::MEDIUM)
                .child(query.question.trim().to_owned()),
        )
        .children((!query.hint.trim().is_empty()).then(|| {
            div()
                .mt_1()
                .text_sm()
                .text_color(theme::muted())
                .child(query.hint.trim().to_owned())
        }))
        .children((!query.options.is_empty()).then(|| {
            div()
                .mt_2()
                .text_xs()
                .text_color(theme::muted())
                .child(if query.multiple {
                    "Choose any, or write your own answer"
                } else {
                    "Choose one, or write your own answer"
                })
        }))
        .child(options)
}

fn option_row(
    (id, step, index): (&str, usize, usize),
    option: &ev_protocol::QueryOption,
    picked: bool,
    view: &Entity<SessionView>,
) -> impl IntoElement {
    let view = view.clone();
    let title = if option.recommended {
        format!("{} · Suggested", option.title.trim())
    } else {
        option.title.trim().to_owned()
    };
    let mut text = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().text_sm().text_color(theme::text()).child(title));
    if !option.description.trim().is_empty() {
        text = text.child(
            div()
                .text_xs()
                .text_color(theme::faint())
                .child(option.description.trim().to_string()),
        );
    }
    let key = div()
        .ml_3()
        .size(px(18.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .text_size(px(11.))
        .when(picked, |k| k.bg(theme::link()).text_color(theme::raised()))
        .when(!picked, |k| {
            k.border_1()
                .border_color(theme::border())
                .text_color(theme::faint())
        })
        .child(letter(index));
    clickable(ElementId::Name(
        format!("option-{id}-{step}-{index}").into(),
    ))
    .debug_selector(move || format!("question-option-{index}"))
    .flex_shrink_0()
    .w_full()
    .min_w_0()
    .flex()
    .items_center()
    .px_3()
    .py_1p5()
    .rounded(px(8.))
    .when(picked, |row| row.bg(theme::fade(theme::link(), 0.08)))
    .when(!picked, |row| row.hover(|row| row.bg(theme::hover())))
    .on_click(move |_, _, cx| {
        view.update(cx, |v, cx| v.pick_option(index, cx));
    })
    .child(text)
    .child(key)
}

fn actions(question: &Question, form: &Form, view: &Entity<SessionView>) -> Div {
    let draft = form.draft;
    let last = draft.step + 1 >= question.questions.len();
    let button = |label: &'static str, delta: isize, primary: bool| {
        let view = view.clone();
        clickable(ElementId::Name(format!("{label}-{}", draft.id).into()))
            .px_3()
            .py_1()
            .rounded_md()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .when(primary, |b| b.bg(theme::link()).text_color(theme::raised()))
            .when(!primary, |b| {
                b.text_color(theme::muted())
                    .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
            })
            .when(!draft.sending, |b| {
                b.on_click(move |_, _, cx| {
                    view.update(cx, |v, cx| v.question_step(delta, cx));
                })
            })
            .child(label)
    };
    let note = draft.sending.then(|| "Sending".to_string());
    let mut row = div()
        .debug_selector(|| "question-actions".into())
        .mt_3()
        .flex()
        .flex_wrap()
        .gap_1()
        .items_center()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme::faint())
                .children(note),
        );
    if draft.step > 0 {
        row = row.child(div().mr_1().child(button("Back", -1, false)));
    }
    row.child(button(
        if draft.sending {
            "Sending…"
        } else if last {
            "Send answers"
        } else {
            "Next question"
        },
        1,
        true,
    ))
}

/// The line of a question: its mark, how many it asked, and a state.
fn line(question: &Question, state: &str, color: ev_gui::Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .text_sm()
        .child(
            div()
                .w(px(cards::MARK_WIDTH))
                .flex_none()
                .child(icons::icon(Icon::MessageQuestion, 14., theme::faint())),
        )
        .child(
            div()
                .flex_none()
                .text_color(theme::muted())
                .child(asked(question.questions.len())),
        )
        .child(
            div()
                .ml_2()
                .flex_none()
                .text_color(color)
                .child(state.to_string()),
        )
}

fn asked(n: usize) -> String {
    format!("Asked {}", crate::tools::plural(n, "question", "questions"))
}

/// What became of a question: nothing to say of a plain answer, else
/// why it has none, and who settled it when they went by a name.
fn answered_state(answer: &Answer, several: bool) -> String {
    let state = if !answer.answers.is_empty() {
        match answer.author.as_ref().filter(|_| several) {
            Some(_) => "Answered".to_string(),
            None => return String::new(),
        }
    } else if answer.reason.is_empty() {
        "Not answered".to_string()
    } else {
        cards::capitalize(&answer.reason)
    };
    cards::by(state, answer.author.as_ref(), several)
}

/// An answered or withdrawn question as one line; opened, the answers
/// hang under a thin rule.
pub fn answered(
    row: usize,
    key: Key,
    question: &Question,
    answer: &Answer,
    (open, several): (bool, bool),
    view: &Entity<SessionView>,
) -> AnyElement {
    let toggle = view.clone();
    let state = answered_state(answer, several);
    let line = clickable(ElementId::NamedInteger("asked".into(), row as u64))
        .flex()
        .items_center()
        .px_1()
        .mx(px(-4.))
        .rounded_md()
        .hover(|l| l.bg(theme::hover()))
        .on_click(move |_, _, cx| toggle.update(cx, |v, cx| v.toggle(key, cx)))
        .child(line(question, &state, theme::faint()).text_size(px(theme::ACTIVITY_TEXT)))
        .child(cards::disclosure(open));
    let mut card = div().flex().flex_col().child(div().flex().child(line));
    if open {
        let mut panel = div()
            .ml(px(cards::MARK_CENTER))
            .pl(px(cards::MARK_WIDTH - cards::MARK_CENTER + 4.))
            .border_l_1()
            .border_color(theme::border())
            .py_1()
            .mb_1()
            .flex()
            .flex_col()
            .gap_1p5()
            .text_sm();
        for (i, query) in question.questions.iter().enumerate() {
            let said = answer
                .answers
                .get(i)
                .map(|r| query.describe(r))
                .unwrap_or_default();
            let (said, color) = if said.is_empty() {
                ("No answer".to_string(), theme::faint())
            } else {
                (said, theme::text())
            };
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(query.question.trim().to_string()),
                    )
                    .child(div().text_color(color).child(said)),
            );
        }
        card = card.child(panel);
    }
    card.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::QueryOption;

    fn question(multiple: bool) -> Question {
        let options = ["a", "b", "c"]
            .map(|t| QueryOption {
                title: t.into(),
                description: String::new(),
                recommended: false,
            })
            .to_vec();
        Question {
            id: "q".into(),
            call_id: "c".into(),
            questions: vec![
                Query {
                    question: "one".into(),
                    options: options.clone(),
                    ..Query::default()
                },
                Query {
                    question: "many".into(),
                    options,
                    multiple,
                    ..Query::default()
                },
            ],
        }
    }

    #[test]
    fn a_settled_question_names_who_settled_it() {
        let reply = ev_protocol::Reply::default();
        let mut answer = Answer {
            answers: vec![reply],
            ..Answer::default()
        };
        assert_eq!(answered_state(&answer, true), "");
        answer.author = Some(ev_protocol::Author {
            name: "Alice".into(),
        });
        assert_eq!(answered_state(&answer, true), "Answered by Alice");
        assert_eq!(answered_state(&answer, false), "");
        answer.answers.clear();
        assert_eq!(answered_state(&answer, true), "Not answered by Alice");
        answer.author = None;
        assert_eq!(answered_state(&answer, true), "Not answered");
        answer.reason = "withdrawn".into();
        assert_eq!(answered_state(&answer, true), "Withdrawn");
    }

    #[test]
    fn picks_follow_the_kind_of_question() {
        let q = question(true);
        let mut draft = Draft::new(&q);
        draft.pick(&q.questions[0], 0);
        draft.pick(&q.questions[0], 2);
        assert_eq!(draft.picks[0], [2], "one answer keeps the last pick");
        draft.step = 1;
        draft.pick(&q.questions[1], 2);
        draft.pick(&q.questions[1], 0);
        draft.pick(&q.questions[1], 9);
        assert_eq!(draft.picks[1], [0, 2]);
        draft.pick(&q.questions[1], 2);
        assert_eq!(draft.picks[1], [0], "a second pick drops it");
        draft.texts[1] = "  also this ".into();
        let replies = draft.replies();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[1].text, "also this");
    }

    #[test]
    fn recommendations_never_preselect_answers() {
        let mut q = question(true);
        for option in &mut q.questions[1].options {
            option.recommended = true;
        }
        let mut draft = Draft::new(&q);
        assert!(draft.picks.iter().all(Vec::is_empty));
        draft.step = 1;
        draft.pick(&q.questions[1], 0);
        draft.pick(&q.questions[1], 2);
        assert_eq!(draft.replies()[1].options, [0, 2]);
        draft.pick(&q.questions[1], 0);
        assert_eq!(draft.replies()[1].options, [2]);
    }

    #[test]
    fn letters_name_options() {
        assert_eq!(letter_option("a"), Some(0));
        assert_eq!(letter_option("c"), Some(2));
        assert_eq!(letter_option("enter"), None);
        assert_eq!(letter_option("A"), None);
        assert_eq!(letter(1), "B");
    }
}
