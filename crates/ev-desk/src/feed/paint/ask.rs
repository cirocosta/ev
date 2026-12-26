//! Rows that wait for the reader or plan the work: approvals, questions
//! and the turn's plan.
//!
//! An approval that waits is not a card, as in the old viewer: a line
//! with the state "Requested approval" in the accent and the tool, the
//! effect the server wrote (four lines, then "Show all (N more lines)"),
//! and the row of buttons, Approve and then Deny, with what answering
//! asks of the reader ("Answering takes control from ...", "Sending").
//! The effect shows once: the call's own text (`ApprovalRow::subject`)
//! follows it only when the effect does not already say it. A decided
//! approval is one line: "Approved", "Denied" or the recorded reason,
//! then the tool and the first line of the effect. A question that waits
//! shows its queries and their options with "Answer in composer"; once
//! answered it shows each query and the reader's reply, and when
//! withdrawn the reason.

use ev_draw::geom::{Point, Rect};
use ev_draw::text::TextStyle;
use ev_live::row::{
    ApprovalRow, AsyncQuestionRow, Decision, PlanRow, QueryRow, QuestionRow, QuestionState,
    StepStatus,
};
use ev_protocol::async_question::Status;
use ev_ui::slot;

use super::{Canvas, LABEL, LEVEL, lines_guess, tint};
use crate::chrome::controls::look as look_of;
use crate::chrome::controls::{Kind, Look, State, look};
use crate::feed::hit::{CardAct, Hit};
use crate::feed::model::{Card, FeedRow, Phase};
use crate::icons::Icon;
use crate::theme::{MONO_LINE, slots, space};

/// The height of an approval's line, settled or waiting: one label line.
const LINE: f32 = LABEL;
/// The space between the lines of a card.
const STEP: f32 = crate::theme::space::S4;
/// How far the effect and the buttons sit in from the row's edge: one
/// level.
pub const INDENT: f32 = LEVEL;
/// The lines of the effect that show before "Show all".
const EFFECT_LINES: usize = 4;
/// The height of the "Show all" link's line.
const LINK_LINE: f32 = LABEL;
/// The space above the buttons.
const BUTTONS_GAP: f32 = crate::theme::space::S8;
/// The height of a button: the control height, as every button has.
pub const BUTTON: f32 = crate::theme::height::CONTROL;
/// The space between the two buttons.
const BUTTONS_APART: f32 = 8.0;
/// The padding of a button, right and left.
const BUTTON_PAD: f32 = crate::theme::space::S12;

pub fn estimate_approval(row: &FeedRow, a: &ApprovalRow, width: f32) -> f32 {
    if a.decision != Decision::Pending || !row.can_answer() {
        return LINE;
    }
    let (text, hidden) = asked(a, row.open());
    let lines = lines_guess(&text, width - INDENT - 8.0, 7.2);
    let link = if hidden > 0 || row.open() {
        STEP + LINK_LINE
    } else {
        0.0
    };
    let note = row.note().map_or(0.0, |note| {
        let inline = format!("Approve Deny {}", note.replace('\n', " "));
        if lines_guess(&inline, width - INDENT - 4.0 * BUTTON_PAD, 7.2) > 1.0 {
            STEP + lines_guess(note, width - INDENT, 7.2) * LABEL
        } else {
            0.0
        }
    });
    LINE + STEP + lines * MONO_LINE + link + BUTTONS_GAP + BUTTON + note
}

pub(crate) fn estimate_question_row(row: &FeedRow, q: &QuestionRow, width: f32) -> f32 {
    estimate_question_content(q, width, row.open(), row.can_answer())
}

fn estimate_question_content(q: &QuestionRow, width: f32, open: bool, allowed: bool) -> f32 {
    let w = width - INDENT;
    let state = question_state(q, allowed);
    let extra =
        if !state.is_empty() && lines_guess(&format!("{} {state}", asked_count(q)), w, 7.0) > 1.0 {
            STEP + lines_guess(&state, w, 7.0) * LABEL
        } else {
            0.0
        };
    if q.state == QuestionState::Pending || !open {
        return LINE + extra;
    }
    LINE + extra
        + q.queries
            .iter()
            .map(|query| {
                crate::theme::space::S8
                    + lines_guess(query.words(), w, 7.0) * 20.0
                    + lines_guess(
                        if query.answer.is_empty() {
                            "No answer"
                        } else {
                            &query.answer
                        },
                        w,
                        7.0,
                    ) * 20.0
            })
            .sum::<f32>()
}

const PLAN_STEP_INSET: f32 = 2.0 * LEVEL;
const PLAN_DISCLOSURE: f32 = LEVEL;

// the plan tool accepts multiline titles; join their nonempty lines.
fn plan_title_lines(title: &str) -> impl Iterator<Item = &str> {
    title
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
}

pub fn estimate_plan(plan: &PlanRow, width: f32, open: bool, st: &crate::theme::Styles) -> f32 {
    if !open {
        return LINE;
    }
    let style = super::activity_text(st, slot::TEXT);
    let measure = |text: &str, inset: f32| {
        if text.is_empty() {
            STEP
        } else {
            STEP + lines_guess(text, width - inset, style.size * 0.52) * style.line_height
        }
    };
    let goal = if plan.goal.is_empty() {
        0.0
    } else {
        measure(&plan.goal, LEVEL)
    };
    // count the painted summary without building it on the estimate path
    let title_bytes =
        plan_title_lines(&plan.title).fold(0, |len, line| len + usize::from(len != 0) + line.len());
    let count_bytes = plan.done.checked_ilog10().unwrap_or(0)
        + plan.steps.len().checked_ilog10().unwrap_or(0)
        + 3;
    let room =
        width - LEVEL - PLAN_DISCLOSURE - space::S8 - count_bytes as f32 * st.small.size * 0.6;
    let title_lines = (title_bytes as f32 / (room / (style.size * 0.52)).max(1.0))
        .ceil()
        .max(1.0);
    title_lines * LINE
        + goal
        + plan
            .steps
            .iter()
            .map(|s| measure(&s.text, PLAN_STEP_INSET))
            .sum::<f32>()
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn padded_plan_title_estimates_as_its_visible_text() {
    use ev_draw::text::CoreTextShaper;
    use ev_live::row::PlanStep;

    let styles = crate::theme::Styles::new(&CoreTextShaper::new());
    let mut plan = PlanRow {
        title: "A B".into(),
        goal: "".into(),
        steps: vec![PlanStep {
            text: "Check the server".into(),
            status: StepStatus::Pending,
        }],
        done: 0,
    };
    let baseline_height = estimate_plan(&plan, 240.0, true, &styles);
    plan.title = format!("A\n{}B", " ".repeat(497)).into();
    let padded = estimate_plan(&plan, 240.0, true, &styles);
    assert!(
        (baseline_height - padded).abs() < 0.01,
        "{baseline_height} vs {padded}"
    );
}

/// What a waiting approval asks to allow: the effect the server wrote,
/// and the call's own text when the effect does not say it; the first
/// lines unless `full`, and how many lines are left out.
fn asked(a: &ApprovalRow, full: bool) -> (String, usize) {
    let effect = a.effect.trim();
    let subject = a.subject.trim();
    let text = if subject.is_empty() || effect.contains(subject) {
        effect.to_owned()
    } else {
        format!("{effect}\n{subject}")
    };
    let lines = text.lines().count();
    if full || lines <= EFFECT_LINES + 1 {
        return (text, 0);
    }
    let kept = text.lines().take(EFFECT_LINES).collect::<Vec<_>>();
    (kept.join("\n"), lines - EFFECT_LINES)
}

/// The most lines of an approval's text that stay folded: the row's
/// default fold is closed when there are some.
pub fn hidden_lines(a: &ApprovalRow) -> usize {
    asked(a, false).1
}

/// An approval.
pub fn approval(c: &mut Canvas, a: &ApprovalRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let first = x + INDENT;
    let top = (LINE - LABEL) / 2.0;
    if a.decision != Decision::Pending || !c.row.can_answer() {
        let (word, color) = match a.decision {
            Decision::Pending => ("Requested approval", ev_ui::slot::ACCENT),
            // ADDED is the diff's faint background tint, not an ink
            Decision::Approved => ("Approved", slots::RUNNING),
            _ if a.reason.trim().is_empty() => ("Denied", slots::FAILED),
            Decision::Denied => ("", slots::FAINT),
        };
        let reason = crate::text::capitalized(a.reason.trim());
        let said = if word.is_empty() {
            reason.as_str()
        } else {
            word
        };
        let said = c.fit(said, tint(st.small, color), w * 0.4);
        let mut at = first;
        at += c.label(&said, tint(st.small, color), at, top) + 6.0;
        let text = a.effect.trim();
        let line = text.lines().next().unwrap_or("");
        let more = if text.lines().nth(1).is_some() {
            " ..."
        } else {
            ""
        };
        let summary = format!("{} \u{b7} {line}{more}", a.tool);
        let summary = c.fit(&summary, st.small, x + w - at);
        c.label(&summary, st.small, at, top);
        return LINE;
    }
    let head = tint(st.small, ev_ui::slot::ACCENT);
    let used = c.label("Requested approval", head, first, top);
    let at = first + used + 6.0;
    let tool = c.fit(&a.tool, st.small, (c.right() - at).max(0.0));
    c.label(&tool, st.small, at, top);
    let mut y = LINE;
    // what the reader is asked to allow, in the monospace font: a few
    // lines unless they ask for all
    let open = c.row.open();
    let (text, hidden) = asked(a, open);
    if !text.is_empty() {
        let style = super::lined(tint(st.mono, slot::TEXT_DIM), MONO_LINE);
        y += STEP;
        y += c.put(&text, style, Point::new(first, y), Some(w - INDENT - 8.0));
    }
    if hidden > 0 || open {
        let words = if open {
            "Show less".to_owned()
        } else {
            format!("Show all ({hidden} more lines)")
        };
        y += STEP;
        let width = c.label(&words, tint(st.small, slots::LINK), first, y);
        c.hit(
            Rect::new(first - 4.0, y - 2.0, width + 8.0, LINK_LINE + 4.0),
            Hit::Fold,
        );
        y += LINK_LINE;
    }
    y += BUTTONS_GAP;
    // Approve answers what waits: the attention button; then Deny, the
    // secondary one. The card is part of a prepared row, a chunk of
    // drawn shapes and hit regions that cannot host the toolkit nodes the
    // button component is made of (it reads the pointer and the
    // keyboard focus from them), so the buttons are drawn here from the
    // component's own values: its look at rest (`controls::look`), the
    // control height, the control radius, 12 points of padding and the
    // label style of its kind (`controls::label_style`). A row has no
    // pointer state, so there is no hover or pressed look; the click is
    // a hit region of the row. A test ties Approve to the component's
    // Attention at rest.
    let mut at = first;
    for (name, approve) in [("Approve", true), ("Deny", false)] {
        let kind = if approve {
            Kind::Attention
        } else {
            Kind::Secondary
        };
        let button = TextStyle {
            line_height: LABEL,
            ..crate::chrome::controls::label_style(kind, (st.row_title, st.row_title_new))
        };
        let state = if c.row.answering() {
            State::Disabled
        } else {
            State::Rest
        };
        let Look { fill, ink } = look(kind, state);
        let fill = fill.unwrap_or(ev_ui::slot::HOVER);
        let width = c.width(name, button) + 2.0 * BUTTON_PAD;
        let rect = Rect::new(at, y, width, BUTTON);
        c.quad(rect, fill, crate::theme::radius::CONTROL);
        c.label(
            name,
            tint(button, ink),
            at + BUTTON_PAD,
            y + (BUTTON - LABEL) / 2.0,
        );
        if !c.row.answering() {
            c.hit(rect, Hit::Decide(approve));
        }
        at += width + BUTTONS_APART;
    }
    // keep the wide actions row; a note that will not fit wraps beneath it.
    if let Some(note) = c.row.note() {
        let needed: f32 = note
            .lines()
            .map(|line| c.width(line, st.small) + crate::theme::space::S4 + crate::theme::space::S8)
            .sum();
        if at + needed <= x + w {
            for line in note.lines() {
                at += crate::theme::space::S4;
                at += c.label(line, st.small, at, y + (BUTTON - LABEL) / 2.0)
                    + crate::theme::space::S8;
            }
        } else {
            let mut bottom = y + BUTTON + STEP;
            for line in note.lines() {
                bottom += c.put(line, st.small, Point::new(first, bottom), Some(w - INDENT));
            }
            return bottom;
        }
    }
    y + BUTTON
}

fn put_question(c: &mut Canvas, query: &QueryRow, style: TextStyle, at: Point, width: f32) -> f32 {
    let Some((words, spans)) = query.inline() else {
        return c.put(query.words(), style, at, Some(width));
    };
    let runs = super::text::runs(&c.st, style, words, spans, 0..words.len());
    c.put_runs((words, &runs), at, Some(width), None).height
}

fn answer_line(c: &mut Canvas, query: &QueryRow, x: f32, mut y: f32, w: f32) -> f32 {
    let st = c.st;
    y += crate::theme::space::S8;
    y += put_question(c, query, st.muted, Point::new(x, y), w);
    let (answer, style) = if query.answer.is_empty() {
        ("No answer", st.small)
    } else {
        (query.answer.as_ref(), st.body)
    };
    y + c.put(answer, style, Point::new(x, y), Some(w))
}

fn asked_count(q: &QuestionRow) -> String {
    match q.queries.len() {
        1 => "Asked 1 question".into(),
        n => format!("Asked {n} questions"),
    }
}

fn withdrawn(q: &QuestionRow) -> String {
    let reason = q.reason.trim();
    crate::text::capitalized(if reason.is_empty() {
        "not answered"
    } else {
        reason
    })
}

fn question_state(q: &QuestionRow, allowed: bool) -> String {
    match q.state {
        QuestionState::Pending if allowed => "Answer in composer".into(),
        QuestionState::Pending => "Waiting for an answer".into(),
        QuestionState::Withdrawn => withdrawn(q),
        QuestionState::Answered => String::new(),
    }
}

/// a question's header remains complete when its status needs another line.
fn question_header(c: &mut Canvas, q: &QuestionRow, state: &str, pending: bool) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    if pending {
        // a kind icon in the gutter, as a call's: a "?" glyph sat off the
        // icon column and smaller than the icons around it
        c.gutter_kind(
            crate::icons::Icon::MessageSquareText,
            slots::FAINT,
            x,
            (0.0, LABEL),
        );
    } else {
        c.gutter_chevron(c.row.open(), x, (0.0, LABEL));
    }
    let first = x + INDENT;
    // the summary line reads like an activity group's: one type and ink
    let used = c.label(&asked_count(q), tint(st.row_title, slot::TEXT), first, 0.0);
    if state.is_empty() {
        return LINE;
    }
    let style = if pending && c.row.can_answer() {
        tint(st.small, slots::QUESTION)
    } else {
        st.small
    };
    let at = first + used + crate::theme::space::S8;
    if at + c.width(state, style) <= x + w {
        c.label(state, style, at, 0.0);
        LINE
    } else {
        let y = LINE + STEP;
        y + c.put(state, style, Point::new(first, y), Some(w - INDENT))
    }
}

/// pending root questions offer the composer; completed ones disclose answers.
pub fn question(c: &mut Canvas, q: &QuestionRow) -> f32 {
    let (x, w) = (c.left, c.w);
    let pending = q.state == QuestionState::Pending;
    let state = question_state(q, c.row.can_answer());
    let head = question_header(c, q, &state, pending);
    if pending {
        if c.row.can_answer() {
            c.hit(Rect::new(x, 0.0, w, head), Hit::Composer);
        }
        return head;
    }
    c.hit(Rect::new(x, 0.0, w, head), Hit::Fold);
    if !c.row.open() {
        return head;
    }
    let mut y = head;
    for query in &q.queries {
        y = answer_line(c, query, x + INDENT, y, w - INDENT);
    }
    // the old answer panel hangs from the disclosure's gutter rule.
    if y > head + STEP {
        c.quad(
            Rect::new(x + INDENT / 2.0, head + STEP, 1.0, y - head - STEP),
            slot::BORDER,
            0.0,
        );
    }
    y
}

/// The turn's plan: a header and a step per line.
pub fn plan(c: &mut Canvas, plan: &PlanRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let foldable = c.row.foldable();
    let open = !foldable || c.row.open();
    let top = 0.0;
    c.gutter_kind(Icon::ListChecks, slots::FAINT, x, (top, LABEL));
    let progress_end = c.right() - PLAN_DISCLOSURE;
    if foldable {
        c.gutter_chevron(open, progress_end, (top, LABEL));
    }
    let at = x + LEVEL;
    let title = plan.title.trim();
    let title = if title.is_empty() { "Plan" } else { title };
    let one_line;
    let title = if title.contains(['\n', '\r']) {
        one_line = plan_title_lines(title).collect::<Vec<_>>().join(" ");
        &one_line
    } else {
        title
    };
    let style = super::activity_title(&st);
    let done = format!("{}/{}", plan.done, plan.steps.len());
    let count_width = c.width(&done, st.small);
    let title_room = (progress_end - at - count_width - space::S8).max(0.0);
    let header = if open && c.width(title, style) > title_room {
        c.put(title, style, Point::new(at, top), Some(title_room))
            .max(LINE)
    } else {
        let shown = c.fit(title, style, title_room);
        c.label(&shown, style, at, top);
        LINE
    };
    c.label_right(&done, st.small, progress_end, top);
    if foldable {
        c.hit(Rect::new(x - 4.0, -2.0, w + 8.0, header + 4.0), Hit::Fold);
    }
    let mut y = header;
    if !open {
        return y;
    }
    if !plan.goal.is_empty() {
        y += STEP;
        y += c.put(
            &plan.goal,
            super::activity_text(&st, slot::TEXT_DIM),
            Point::new(at, y),
            Some(w - LEVEL),
        );
    }
    for step in &plan.steps {
        // the marks of the plan in the Details panel
        let (icon, color) = match step.status {
            StepStatus::Done => (Icon::CircleCheck, slots::RUNNING),
            StepStatus::InProgress => (Icon::Loader, slot::TEXT_DIM),
            StepStatus::Pending => (Icon::Circle, slots::FAINT),
        };
        y += STEP;
        c.gutter_kind(icon, color, at, (y, LINE));
        let ink = if step.status == StepStatus::Done {
            slot::TEXT_DIM
        } else {
            slot::TEXT
        };
        y += c.put(
            &step.text,
            super::activity_text(&st, ink),
            Point::new(x + PLAN_STEP_INSET, y),
            Some(w - PLAN_STEP_INSET),
        );
    }
    y
}

/// What the head of a card says of where it stands.
fn card_state(q: &AsyncQuestionRow, look: &Card) -> &'static str {
    match (q.status, look.phase) {
        (_, Phase::Busy) => "Sending",
        (_, Phase::Uncertain) => "Not confirmed",
        (Status::Open, _) => "Waiting for your reply",
        (Status::ReplyQueued, _) => "Reply sent",
        (Status::Journaled, _) => "Answered",
        (Status::DeliveryInterrupted, _) => "Delivery interrupted",
        (Status::Closed, _) => "Closed",
    }
}

/// Whether the card still asks something of the reader.
fn card_waits(q: &AsyncQuestionRow) -> bool {
    matches!(q.status, Status::Open | Status::DeliveryInterrupted)
}

/// The buttons of a card: what the reader can do from here.
fn card_buttons(q: &AsyncQuestionRow, look: &Card) -> &'static [(&'static str, CardAct, Kind)] {
    if look.phase == Phase::Uncertain {
        return &[("Try again", CardAct::Retry, Kind::Attention)];
    }
    match q.status {
        Status::Open => &[
            ("Reply", CardAct::Reply, Kind::Attention),
            ("Later", CardAct::Later, Kind::Secondary),
        ],
        // an answer whose turn ended without an outcome cannot be resumed
        Status::DeliveryInterrupted if !q.delivery_uncertain => &[
            ("Resume", CardAct::Resume, Kind::Attention),
            ("Later", CardAct::Later, Kind::Secondary),
        ],
        _ => &[],
    }
}

fn card_line(q: &AsyncQuestionRow) -> String {
    let first = q.queries.first().map_or("", QueryRow::words);
    format!("Question put away: {first}")
}

pub(crate) fn estimate_card(row: &FeedRow, q: &AsyncQuestionRow, width: f32) -> f32 {
    let look = row.card().cloned().unwrap_or_default();
    let w = width - INDENT;
    if look.later && card_waits(q) {
        return LINE;
    }
    let mut height = LINE;
    for query in &q.queries {
        height += crate::theme::space::S8 + lines_guess(query.words(), w, 7.0) * 20.0;
        if !query.answer.is_empty() {
            height += lines_guess(&query.answer, w, 7.0) * 20.0;
        } else if !query.options.is_empty() && card_waits(q) {
            height += LABEL;
        }
    }
    if !card_buttons(q, &look).is_empty() {
        height += BUTTONS_GAP + BUTTON;
    }
    if let Some(notice) = &look.notice {
        height += STEP + lines_guess(notice, w, 7.0) * LABEL;
    }
    height
}

/// A nonblocking question card: its queries, then Reply and Later while
/// it is open. Later folds it to one line that unfolds it again; nothing
/// here takes the keyboard.
pub fn card(c: &mut Canvas, q: &AsyncQuestionRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let first = x + INDENT;
    let look = c.row.card().cloned().unwrap_or_default();
    let waits = card_waits(q);
    c.gutter_kind(
        crate::icons::Icon::MessageSquareText,
        if waits { slots::QUESTION } else { slots::FAINT },
        x,
        (0.0, LABEL),
    );
    if look.later && waits {
        let line = card_line(q);
        let line = c.fit(&line, st.small, w - INDENT);
        c.label(&line, tint(st.small, slots::LINK), first, 0.0);
        c.hit(Rect::new(x, 0.0, w, LINE), Hit::Card(CardAct::Show));
        return LINE;
    }
    let used = c.label("Question", tint(st.row_title, slot::TEXT), first, 0.0);
    let state = card_state(q, &look);
    let ink = if waits { slots::QUESTION } else { slots::FAINT };
    let state = c.fit(state, st.small, (w - INDENT - used - 8.0).max(0.0));
    c.label(
        &state,
        tint(st.small, ink),
        first + used + crate::theme::space::S8,
        0.0,
    );
    let mut y = LINE;
    for query in &q.queries {
        y += crate::theme::space::S8;
        y += put_question(c, query, st.body, Point::new(first, y), w - INDENT);
        if !query.answer.is_empty() {
            y += c.put(
                &query.answer,
                st.muted,
                Point::new(first, y),
                Some(w - INDENT),
            );
        } else if !query.options.is_empty() && waits {
            let titles: Vec<&str> = query.options.iter().map(|o| o.title.as_ref()).collect();
            let titles = titles.join(" \u{b7} ");
            let titles = c.fit(&titles, st.small, w - INDENT);
            c.label(&titles, st.small, first, y);
            y += LABEL;
        }
    }
    let buttons = card_buttons(q, &look);
    if !buttons.is_empty() {
        y += BUTTONS_GAP;
        let mut at = first;
        for &(name, act, kind) in buttons {
            let button = TextStyle {
                line_height: LABEL,
                ..crate::chrome::controls::label_style(kind, (st.row_title, st.row_title_new))
            };
            let busy = look.phase == Phase::Busy;
            let Look { fill, ink } =
                look_of(kind, if busy { State::Disabled } else { State::Rest });
            let fill = fill.unwrap_or(ev_ui::slot::HOVER);
            let width = c.width(name, button) + 2.0 * BUTTON_PAD;
            let rect = Rect::new(at, y, width, BUTTON);
            c.quad(rect, fill, crate::theme::radius::CONTROL);
            c.label(
                name,
                tint(button, ink),
                at + BUTTON_PAD,
                y + (BUTTON - LABEL) / 2.0,
            );
            if !busy {
                c.hit(rect, Hit::Card(act));
            }
            at += width + BUTTONS_APART;
        }
        y += BUTTON;
    }
    if let Some(notice) = &look.notice {
        y += STEP;
        y += c.put(notice, st.small, Point::new(first, y), Some(w - INDENT));
    }
    y
}
