//! The right panel's Prompt page: what the model was given for one turn,
//! from `Hub::turn_prompt`. The turn header's "Prompt" control opens it.
//!
//! The old viewer opens a prompt inspector (`inspect_prompt`,
//! `ev-view/src/session/prompts.rs`) with pages for the prompt, the
//! instructions, the tools and the sources. This page is the simplest
//! faithful form: one titled block of plain text for each part, newest
//! revision first, each in a field the reader can select and copy from.
//! What is simplified: no pages or tabs inside the panel, no syntax
//! colors for the tool definitions' JSON, and the blocks scroll inside
//! themselves at 14 lines instead of sharing one document.

use ev_draw::color::Paint;
use ev_live::{SessionKey, TurnPrompt};
use ev_ui::{Edges, Id, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use crate::theme::{Styles, slots};

/// The most lines a block shows before it scrolls.
const LINES: u32 = 14;

/// One titled block of text.
pub struct Section {
    pub title: String,
    pub text: String,
    mono: bool,
    field: TextFieldState,
}

impl Section {
    fn new(title: String, text: String, mono: bool) -> Self {
        let mut field = TextFieldState::new();
        field.set_text(&text);
        Self {
            title,
            text,
            mono,
            field,
        }
    }
}

/// Where the page's contents are.
pub enum Load {
    /// The request is out.
    Loading,
    /// The data plane said why there is nothing.
    Failed(String),
    /// The turn's prompt.
    Ready { number: u32, sections: Vec<Section> },
}

/// The Prompt page of one session's turn.
pub struct Page {
    pub session: SessionKey,
    /// The turn's row id.
    pub turn: u64,
    pub load: Load,
}

impl Page {
    /// A page waiting for the prompt of the turn whose head row is `turn`.
    pub fn loading(session: SessionKey, turn: u64) -> Self {
        Self {
            session,
            turn,
            load: Load::Loading,
        }
    }

    /// Takes the answer of the data plane.
    pub fn set(&mut self, answer: Result<&TurnPrompt, &str>) {
        self.load = match answer {
            Ok(prompt) => Load::Ready {
                number: prompt.number,
                sections: sections(prompt),
            },
            Err(why) => Load::Failed(why.to_owned()),
        };
    }
}

/// The blocks of a turn's prompt: what the reader asked, steered input,
/// each revision of the system prompt and its tools (the last first), and
/// the sources.
pub fn sections(prompt: &TurnPrompt) -> Vec<Section> {
    let mut out = Vec::new();
    if !prompt.prompt.is_empty() {
        out.push(Section::new("Prompt".into(), prompt.prompt.clone(), false));
    }
    if !prompt.steered.is_empty() {
        out.push(Section::new(
            "Steered input".into(),
            prompt.steered.join("\n\n"),
            false,
        ));
    }
    let n = prompt.revisions.len();
    for (at, revision) in prompt.revisions.iter().enumerate().rev() {
        let of = if n > 1 {
            format!(" \u{b7} revision {} of {n}", at + 1)
        } else {
            String::new()
        };
        out.push(Section::new(
            format!("System instructions{of}"),
            revision.instructions.to_string(),
            false,
        ));
        out.push(Section::new(
            format!("Tool definitions{of}"),
            revision.tools.clone(),
            true,
        ));
    }
    if n == 0 {
        out.push(Section::new(
            "System instructions".into(),
            "No prompt revision was recorded for this turn.".into(),
            false,
        ));
    }
    out.push(Section::new(
        "Instructions and skills".into(),
        prompt.sources.clone(),
        true,
    ));
    out
}

/// Declares the page in the panel's body.
pub fn show(ui: &mut Ui, styles: &Styles, page: &mut Page) {
    let theme = ui.theme().clone();
    let code = Paint::indexed(slots::CODE_BG);
    let scroll = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.scroll(Id::new("prompt"), &scroll, |ui| {
        let column = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::all(16.0))
            .gap(8.0);
        ui.container(Id::new("body"), &column, |ui| match &mut page.load {
            Load::Loading => ui.label(
                Id::new("loading"),
                "Loading the prompt\u{2026}",
                &styles.control_muted,
                false,
            ),
            Load::Failed(why) => ui.label(Id::new("failed"), why, &styles.error, true),
            Load::Ready { number, sections } => {
                ui.label(
                    Id::new("head"),
                    &format!("Turn {number}"),
                    &styles.row_title_new,
                    false,
                );
                for (at, section) in sections.iter_mut().enumerate() {
                    ui.label(
                        Id::new("title").with(at as u64),
                        &section.title,
                        &styles.control_muted,
                        true,
                    );
                    let mut style = TextFieldStyle::from_theme(&theme);
                    style.max_lines = LINES;
                    style.fill = Some(code);
                    style.border = None;
                    style.padding = Edges::all(8.0);
                    // no ring around a block that only holds text
                    style.focus_border = Some((0.0, Paint::indexed(slots::LINK)));
                    if section.mono {
                        style.text = styles.mono;
                    }
                    let r = ui.text_field(
                        Id::new("block").with(at as u64),
                        &mut section.field,
                        "",
                        &style,
                    );
                    // the text is for reading and copying: an edit is undone
                    if r.changed {
                        section.field.set_text(&section.text);
                    }
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_live::PromptRevision;

    fn prompt(revisions: usize) -> TurnPrompt {
        TurnPrompt {
            number: 2,
            prompt: "ask".into(),
            steered: vec!["one".into(), "two".into()],
            revisions: (0..revisions)
                .map(|n| PromptRevision {
                    seq: n as u64,
                    time: ev_protocol::Time::default(),
                    scope: "".into(),
                    instructions: format!("rules {n}").into(),
                    tools: format!("tools {n}"),
                })
                .collect(),
            sources: "files".into(),
        }
    }

    #[test]
    fn the_blocks_are_the_prompt_then_the_newest_revision_first_then_sources() {
        let titles: Vec<_> = sections(&prompt(2)).into_iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            [
                "Prompt",
                "Steered input",
                "System instructions \u{b7} revision 2 of 2",
                "Tool definitions \u{b7} revision 2 of 2",
                "System instructions \u{b7} revision 1 of 2",
                "Tool definitions \u{b7} revision 1 of 2",
                "Instructions and skills",
            ]
        );
        let one = sections(&prompt(1));
        assert_eq!(one[2].title, "System instructions");
        assert_eq!(one[2].text, "rules 0");
        assert_eq!(
            sections(&prompt(0))[2].text,
            "No prompt revision was recorded for this turn."
        );
    }
}
