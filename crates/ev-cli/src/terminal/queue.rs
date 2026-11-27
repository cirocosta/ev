//! A snapshot of undelivered inputs already recorded by the server.
use std::borrow::Cow;
use std::fmt::Write as _;

use ev_protocol::Input;
use unicode_segmentation::UnicodeSegmentation as _;

use super::editor;
use crate::selection::single_line;

const RECENT: usize = 8;
const PREVIEW_BYTES: usize = 512;

pub(super) fn snapshot(inputs: &[Input], all: bool, columns: u16) -> String {
    if inputs.is_empty() {
        return "No recorded inputs waiting.".into();
    }
    let count = inputs.len();
    let shown = if all { count } else { count.min(RECENT) };
    let mut text = format!(
        "{count} recorded input{}",
        if count == 1 { "" } else { "s" }
    );
    let cells = usize::from(columns).saturating_sub(2);
    for input in &inputs[..shown] {
        let mode = if input.mode == ev_protocol::STEER {
            "steer"
        } else {
            "queue"
        };
        let label = label(input);
        let end = label.floor_char_boundary(PREVIEW_BYTES);
        // A byte limit may land inside a grapheme. Omit that last cluster
        // before fitting the preview, without scanning the rest of the input.
        let prefix = if end == label.len() {
            &label[..]
        } else {
            let safe = label[..end]
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(at, _)| at);
            &label[..safe]
        };
        let line = format!("{mode}  {}", single_line(prefix));
        let visible = editor::fit(&line, cells);
        text.push('\n');
        if cells > 0 && (end < label.len() || visible.len() < line.len()) {
            text.push_str(&editor::fit(&line, cells - 1));
            text.push('…');
        } else {
            text.push_str(&visible);
        }
    }
    if shown < count {
        let _ = write!(text, "\nShowing {shown} of {count} · /queue --all");
    }
    text
}

fn label(input: &Input) -> Cow<'_, str> {
    if input.compact {
        return ev_protocol::COMPACT_LABEL.into();
    }
    let has_preview = |text: &str| {
        !text[..text.floor_char_boundary(PREVIEW_BYTES)]
            .trim()
            .is_empty()
    };
    if let Some(voice) = &input.voice {
        return if has_preview(&voice.human) {
            voice.human.as_str()
        } else {
            "Voice input"
        }
        .into();
    }
    if let Some(review) = &input.review {
        let n = review.comments.len();
        return format!("Review · {n} comment{}", if n == 1 { "" } else { "s" }).into();
    }
    if input.implementation.is_some() {
        return "Plan implementation".into();
    }
    match input.from.as_str() {
        ev_protocol::INPUT_FROM_PARENT => "Parent session input".into(),
        ev_protocol::INPUT_FROM_PLAN => "Plan implementation".into(),
        ev_protocol::INPUT_FROM_GOAL => "Goal continuation".into(),
        ev_protocol::INPUT_FROM_HUMAN_SHELL => "Shell command".into(),
        ev_protocol::INPUT_FROM_VOICE => "Voice input".into(),
        ev_protocol::INPUT_FROM_NOTIFICATION => "Notification".into(),
        "" if has_preview(&input.text) => input.text.as_str().into(),
        "" if input.attachments.len() == 1 => "1 image".into(),
        "" if !input.attachments.is_empty() => format!("{} images", input.attachments.len()).into(),
        _ => "Session input".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{Attachment, VoiceInput};
    use unicode_width::UnicodeWidthStr as _;

    #[test]
    fn the_brief_queue_keeps_the_first_eight_in_delivery_order() {
        let inputs: Vec<_> = (0..10)
            .map(|i| Input {
                text: format!("draft {i}"),
                mode: if i == 1 { "steer" } else { "queue" }.into(),
                ..Input::default()
            })
            .collect();
        let brief = snapshot(&inputs, false, 60);
        assert_eq!(brief.lines().count(), 10);
        assert!(brief.starts_with("10 recorded inputs\nqueue  draft 0\nsteer  draft 1\n"));
        assert!(brief.ends_with("queue  draft 7\nShowing 8 of 10 · /queue --all"));
        let all = snapshot(&inputs, true, 60);
        assert_eq!(all.lines().count(), 11);
        assert!(all.ends_with("queue  draft 8\nqueue  draft 9"));
        assert_eq!(snapshot(&[], false, 60), "No recorded inputs waiting.");
    }

    #[test]
    fn generated_inputs_show_their_purpose_or_human_transcript() {
        let wrapped = |from: &str| Input {
            from: from.into(),
            text: "internal wrapper".into(),
            ..Input::default()
        };
        let voice = Input {
            voice: Some(VoiceInput {
                human: "check the build".into(),
                ..VoiceInput::default()
            }),
            ..wrapped(ev_protocol::INPUT_FROM_VOICE)
        };
        let inputs = [
            voice,
            wrapped(ev_protocol::INPUT_FROM_HUMAN_SHELL),
            wrapped(ev_protocol::INPUT_FROM_GOAL),
            Input {
                compact: true,
                ..Input::default()
            },
            Input {
                attachments: vec![Attachment::default()],
                ..Input::default()
            },
        ];
        assert_eq!(
            snapshot(&inputs, false, 80),
            format!(
                "5 recorded inputs\nqueue  check the build\nqueue  Shell command\nqueue  Goal continuation\nqueue  {}\nqueue  1 image",
                ev_protocol::COMPACT_LABEL
            )
        );
    }

    #[test]
    fn a_legacy_voice_wrapper_and_a_blank_image_caption_get_labels() {
        let voice = Input {
            text: "private voice wrapper".into(),
            voice: Some(VoiceInput {
                request: "request".into(),
                ..VoiceInput::default()
            }),
            ..Input::default()
        };
        let image = Input {
            text: " \n\t".into(),
            attachments: vec![Attachment::default()],
            ..Input::default()
        };
        assert_eq!(
            snapshot(&[voice, image], false, 80),
            "2 recorded inputs\nqueue  Voice input\nqueue  1 image"
        );
    }

    #[test]
    fn queued_text_stays_on_one_line_and_ends_at_a_whole_grapheme() {
        let input = Input {
            text: format!("a\nb\t{}{}", "👩‍🔧".repeat(5), "z".repeat(1 << 20)),
            ..Input::default()
        };
        let result = snapshot(std::slice::from_ref(&input), false, 20);
        assert_eq!(result.lines().nth(1), Some("queue  a b 👩‍🔧👩‍🔧👩‍🔧…"));
        assert!(result.lines().all(|line| line.width() <= 18));
        let giant = Input {
            text: format!("e{}", "\u{301}".repeat(100_000)),
            ..Input::default()
        };
        let result = snapshot(&[giant], true, 80);
        assert_eq!(result.lines().nth(1), Some("queue  …"));
    }
}
