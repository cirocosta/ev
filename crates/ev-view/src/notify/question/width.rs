//! A stable reading width for the whole question, not just its current step.

use ev_gui::{FontWeight, TextRun, Window, px};
use ev_protocol::Question;

use crate::theme;

const MIN: f32 = 360.;
const MAX: f32 = 560.;

pub(in crate::notify) fn preferred_width(question: &Question, window: &Window) -> f32 {
    question
        .questions
        .iter()
        .fold(MIN, |width, query| {
            // Aim for a short paragraph, while letting ordinary option titles fit
            // on one line. At the cap both still wrap; nothing is truncated.
            let prompt = text_width(&query.question, FontWeight::MEDIUM, window) / 2.5 + 24.;
            let choices = query
                .options
                .iter()
                .map(|option| {
                    // card padding, option padding, and the selection mark and gap.
                    text_width(&option.title, FontWeight::NORMAL, window) + 68.
                })
                .fold(MIN, f32::max);
            width.max(prompt).max(choices)
        })
        .clamp(MIN, MAX)
        .ceil()
}

fn text_width(text: &str, weight: FontWeight, window: &Window) -> f32 {
    let mut font = ev_gui::font(theme::SANS);
    font.weight = weight;
    text.trim()
        .lines()
        .map(|line| {
            let run = TextRun {
                len: line.len(),
                font: font.clone(),
                color: theme::text().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f32::from(
                window
                    .text_system()
                    .shape_line(line.to_string().into(), px(12.5), &[run], None)
                    .width,
            )
        })
        .fold(0., f32::max)
}
