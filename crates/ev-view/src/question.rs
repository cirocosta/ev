//! The questions the model asks the reader: a form, one question at a
//! time, while they wait, and one line once they are answered.

mod context;
pub use context::{ContextPanel, QuestionContext, context};

use ev_protocol::{Answer, Query, Question, Reply};
use gpui::{
    AnyElement, Div, ElementId, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    ParentElement, Styled, div, prelude::*, px,
};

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

    /// What changes the height of the form: the question on screen, the
    /// lines of its text, and whether it sends.
    pub fn shape(&self) -> u64 {
        let text = &self.texts[self.step];
        (self.step as u64) << 40
            | (text.lines().count() as u64 + text.len() as u64 / 60) << 1
            | u64::from(self.sending)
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
}

impl Asking {
    pub fn new<T>(cx: &mut gpui::Context<T>) -> Self {
        Self {
            draft: None,
            editor: cx.new(|cx| Editor::new("Describe another answer", cx)),
            focus: cx.focus_handle(),
            take_focus: false,
        }
    }

    /// Gives the form the keys when it asked for them.
    pub fn focus_now(&mut self, window: &mut gpui::Window) {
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
    /// Who has control, when answering takes it from another client.
    pub takes: Option<&'static str>,
}

/// A waiting question. Without a form, as in a child's transcript or a
/// closed session, it only says that it waits.
pub fn waiting(question: &Question, form: Option<Form>, view: &Entity<SessionView>) -> AnyElement {
    let Some(form) = form else {
        return line(question, "Waiting for an answer", theme::accent()).into_any_element();
    };
    let draft = form.draft;
    let step = draft.step.min(question.questions.len().saturating_sub(1));
    let Some(query) = question.questions.get(step) else {
        return div().into_any_element();
    };
    let keys = view.clone();
    let focus = form.focus.clone();
    let mut card = div()
        .track_focus(form.focus)
        .on_key_down(move |e: &KeyDownEvent, window, cx| {
            if focus.is_focused(window) {
                keys.update(cx, |v, cx| v.question_key(e, cx));
            }
        })
        .flex()
        .flex_col()
        .p_4()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::border())
        .child(div().text_xs().text_color(theme::faint()).child(format!(
            "Question {} of {}",
            step + 1,
            question.questions.len()
        )))
        .child(
            div()
                .mt_1()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(query.question.trim().to_string()),
        );
    // the form has room: its hint and descriptions stay in view, unlike
    // the compact surfaces' Context disclosure.
    if !query.hint.trim().is_empty() {
        card = card.child(
            div()
                .mt_0p5()
                .text_sm()
                .text_color(theme::faint())
                .child(query.hint.trim().to_string()),
        );
    }
    card = card.child(
        div()
            .mt_2()
            .text_xs()
            .text_color(theme::muted())
            .child(if query.multiple {
                "Choose any"
            } else {
                "Choose one"
            }),
    );
    let picks = &draft.picks[step];
    let mut options = div().mt_1().flex().flex_col().gap_1();
    for (i, option) in query.options.iter().enumerate() {
        options = options.child(option_row(
            (&draft.id, step, i),
            option,
            picks.contains(&i),
            view,
        ));
    }
    card.child(options)
        .child(
            div()
                .mt_1()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(theme::border())
                .text_sm()
                .child(form.editor.clone()),
        )
        .child(actions(question, &form, view))
        .into_any_element()
}

fn option_row(
    (id, step, index): (&str, usize, usize),
    option: &ev_protocol::QueryOption,
    picked: bool,
    view: &Entity<SessionView>,
) -> impl IntoElement {
    let view = view.clone();
    let title = div()
        .flex()
        .items_baseline()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .text_sm()
                .text_color(theme::text())
                .child(option.title.trim().to_string()),
        )
        .children(option.recommended.then(|| {
            div()
                .flex_none()
                .text_xs()
                .text_color(theme::accent())
                .child("Suggested")
        }));
    let mut text = div().flex_1().min_w_0().flex().flex_col().child(title);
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
        .when(picked, |k| {
            k.bg(theme::accent()).text_color(theme::raised())
        })
        .when(!picked, |k| {
            k.border_1()
                .border_color(theme::border())
                .text_color(theme::faint())
        })
        .child(letter(index));
    clickable(ElementId::Name(
        format!("option-{id}-{step}-{index}").into(),
    ))
    .flex()
    .items_center()
    .px_3()
    .py_1p5()
    .rounded(px(8.))
    .when(picked, |row| row.bg(theme::selected()))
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
            .when(primary, |b| {
                b.bg(theme::accent()).text_color(theme::raised())
            })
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
    let note = if draft.sending {
        Some("Sending".to_string())
    } else {
        form.takes
            .map(|who| format!("Answering takes control from {who}"))
    };
    let mut row = div().mt_3().flex().items_center().child(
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
    row.child(button(if last { "Send" } else { "Next" }, 1, true))
}

/// The line of a question: its mark, how many it asked, and a state.
fn line(question: &Question, state: &str, color: gpui::Rgba) -> Div {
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
    if n == 1 {
        "Asked 1 question".into()
    } else {
        format!("Asked {n} questions")
    }
}

/// An answered or withdrawn question as one line; opened, the answers
/// hang under a thin rule.
pub fn answered(
    row: usize,
    key: Key,
    question: &Question,
    answer: &Answer,
    open: bool,
    view: &Entity<SessionView>,
) -> AnyElement {
    let toggle = view.clone();
    let state = if answer.answers.is_empty() {
        cards::capitalize(if answer.reason.is_empty() {
            "not answered"
        } else {
            &answer.reason
        })
    } else {
        String::new()
    };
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
