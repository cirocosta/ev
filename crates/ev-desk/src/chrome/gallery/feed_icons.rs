//! Reference specimens for the glyphs painted by the conversation feed.

use ev_draw::color::Paint;
use ev_live::row::ToolState;
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui, slot};

use crate::feed::paint::{GUTTER_CHEVRON, GUTTER_KIND, tool};
use crate::icons::{self, Icon, Mark};
use crate::theme::{Styles, role, slots, space};

#[derive(Clone, Copy)]
enum MarkKind {
    Svg(Icon, u8),
    Small(Icon, u8, f32),
    Dot(u8),
    Text(&'static str, u8),
    Tool(&'static str, ToolState),
    None,
}

use MarkKind::{Dot, None as NoMark, Small, Svg, Text, Tool};

struct Specimen(MarkKind, &'static str, &'static str);

const FAINT: u8 = slots::FAINT;
const DIM: u8 = slot::TEXT_DIM;
const FAILED: u8 = slots::FAILED;

const EVENTS: &[Specimen] = &[
    Specimen(
        Svg(Icon::MessageSquareText, FAINT),
        "Assistant commentary",
        "I’ll check which process serves port 7448.",
    ),
    Specimen(Svg(Icon::Brain, DIM), "Thinking · live", "Thinking"),
    Specimen(
        Svg(Icon::Brain, FAINT),
        "Thinking · recorded",
        "Thought for 2s",
    ),
    Specimen(
        Svg(Icon::ListChecks, FAINT),
        "Plan",
        "Diagnose the API mismatch · 1/3",
    ),
    Specimen(
        Svg(Icon::MessageSquareHelp, FAINT),
        "Blocking question · pending",
        "Asked 1 question · Answer in composer",
    ),
    Specimen(
        Svg(Icon::MessageSquareHelp, slots::QUESTION),
        "Async question · pending",
        "Question · Which machine should I check?",
    ),
    Specimen(
        Svg(Icon::MessageSquareHelp, FAINT),
        "Async question · resolved",
        "Question · Replied",
    ),
    Specimen(
        Small(Icon::Waveform, FAINT, 12.0),
        "Voice session divider",
        "Voice connected",
    ),
    Specimen(
        Small(Icon::Waveform, DIM, 13.0),
        "Spoken input",
        "Can you summarize what changed?",
    ),
    Specimen(
        Small(Icon::Waveform, slot::ACCENT, 13.0),
        "Spoken assistant response",
        "The desktop and phone now agree.",
    ),
    Specimen(
        Svg(Icon::Clock, FAINT),
        "Scheduled input",
        "Scheduled run · Check the build",
    ),
    Specimen(
        Svg(Icon::Check, FAINT),
        "Accepted plan input",
        "Plan accepted · Run the focused tests",
    ),
    Specimen(
        Svg(Icon::RotateCw, FAINT),
        "Goal or other automatic input",
        "Goal continuation · Verify the fix",
    ),
    Specimen(
        Svg(Icon::TriangleAlert, FAILED),
        "Error notice",
        "The server disconnected before the turn finished.",
    ),
    Specimen(
        Svg(Icon::Mail, FAINT),
        "Peer message",
        "Message from the review session",
    ),
    Specimen(
        Svg(Icon::GitFork, FAINT),
        "Fork notice",
        "Forked from session a1b2c3d4",
    ),
    Specimen(
        Text("↓", FAINT),
        "Compaction requested",
        "Compaction requested",
    ),
    Specimen(
        Text("✕", FAINT),
        "Discard notice",
        "Discarded a queued prompt",
    ),
    Specimen(Text("•", FAINT), "Diagram notice", "Diagram rendered"),
    Specimen(
        Text("•", FAINT),
        "File edit notice",
        "Edited src/main.rs · +4 −2",
    ),
    Specimen(Text("▤", FAINT), "File attachment", "build.log · 4 KB"),
    Specimen(Text("■", FAINT), "Interrupted response", "Interrupted"),
];

const TOOLS: &[Specimen] = &[
    Specimen(
        Tool("mcp__ev_github__get_pull_request", ToolState::Done),
        "GitHub · pull request",
        "Read PR #2430",
    ),
    Specimen(
        Tool("mcp__ev_github__get_body", ToolState::Done),
        "GitHub · body",
        "Read PR description #2430",
    ),
    Specimen(
        Tool("mcp__ev_github__list_pull_files", ToolState::Done),
        "GitHub · changed files",
        "Read changed files #2430",
    ),
    Specimen(
        Tool("mcp__ev_github__get_checks", ToolState::Done),
        "GitHub · CI checks",
        "Read CI checks #2430",
    ),
    Specimen(
        Tool("mcp__ev_github__get_job_log", ToolState::Done),
        "GitHub · Actions log",
        "Read Actions log job #301",
    ),
    Specimen(
        Tool("mcp__ev_github__create_pull_request", ToolState::Done),
        "GitHub · create PR",
        "Opened PR octo/project",
    ),
    Specimen(
        Tool("mcp__ev_github__merge_pull_request", ToolState::Running),
        "GitHub · merge PR",
        "Merging PR #2430",
    ),
    Specimen(
        Tool("shell", ToolState::Done),
        "shell / experiment",
        "Ran git status --short",
    ),
    Specimen(
        Tool("codemode", ToolState::Done),
        "codemode",
        "Ran a program of tool calls",
    ),
    Specimen(
        Tool("read_file", ToolState::Done),
        "read_file",
        "Read ./Makefile:1",
    ),
    Specimen(
        Tool("edit_file", ToolState::Done),
        "write_file / edit_file",
        "Edited ./src/main.rs",
    ),
    Specimen(
        Tool("glob_files", ToolState::Done),
        "glob_files",
        "Listed **/*.rs in ./src",
    ),
    Specimen(
        Tool("grep_files", ToolState::Done),
        "grep_files / mcp_search",
        "Searched API_VERSION in ./src",
    ),
    Specimen(
        Tool("subagent", ToolState::Done),
        "subagent",
        "Scheduled an independent review",
    ),
    Specimen(
        Tool("machines", ToolState::Done),
        "machines",
        "Listed machines",
    ),
    Specimen(
        Tool("skill", ToolState::Done),
        "skill",
        "Read the review skill",
    ),
    Specimen(
        Tool("browser", ToolState::Done),
        "browser",
        "Opened the local preview",
    ),
    Specimen(
        Tool("mcp__example__list", ToolState::Done),
        "mcp_select_tool / mcp__*",
        "Listed project issues",
    ),
    Specimen(
        Tool("session_self", ToolState::Done),
        "Other tool names",
        "Read session identity",
    ),
];

const STATES: &[Specimen] = &[
    Specimen(
        Dot(DIM),
        "Folded turn · running or interrupted",
        "Check the pairing flow · running",
    ),
    Specimen(
        Dot(FAILED),
        "Folded turn · failed",
        "Check the pairing flow · failed",
    ),
    Specimen(
        Tool("shell", ToolState::Running),
        "Tool call · running",
        "Running cargo test · Running",
    ),
    Specimen(
        Tool("shell", ToolState::Failed),
        "Tool call · failed or interrupted",
        "Ran cargo test · Failed",
    ),
    Specimen(
        Svg(Icon::Loader, DIM),
        "Activity group · running",
        "Running 3 commands",
    ),
    Specimen(
        Svg(Icon::CircleAlert, FAILED),
        "Activity group · failures",
        "Ran 3 commands (failure count does not fit)",
    ),
    Specimen(
        Svg(Icon::Loader, FAILED),
        "Activity group · running with failures",
        "Running 3 commands (failure count does not fit)",
    ),
    Specimen(
        Svg(Icon::Circle, FAINT),
        "Plan step · pending",
        "Add the phone to the server",
    ),
    Specimen(
        Svg(Icon::Loader, DIM),
        "Plan step · in progress",
        "Verify the pairing workflow",
    ),
    Specimen(
        Svg(Icon::CircleCheck, slots::RUNNING),
        "Plan step · done",
        "Check the installed build",
    ),
    Specimen(
        Svg(Icon::Circle, FAINT),
        "Subagent · other or queued",
        "Review the changes · queued",
    ),
    Specimen(
        Svg(Icon::Loader, DIM),
        "Subagent · running",
        "Review the changes · running",
    ),
    Specimen(
        Svg(Icon::Check, FAINT),
        "Subagent · done",
        "Review the changes · completed",
    ),
    Specimen(
        Svg(Icon::X, FAILED),
        "Subagent · failed",
        "Review the changes · failed",
    ),
    Specimen(
        Svg(Icon::Square, slots::WAITING),
        "Subagent · interrupted or cancelled",
        "Review the changes · cancelled",
    ),
    Specimen(
        Text("✓", FAINT),
        "Test case · passed",
        "pairing::server_matches",
    ),
    Specimen(
        Text("✕", FAILED),
        "Test case · failed",
        "pairing::wrong_api",
    ),
    Specimen(
        Text("–", FAINT),
        "Test case · skipped",
        "pairing::physical_device",
    ),
];

const CONTROLS: &[Specimen] = &[
    Specimen(
        Svg(Icon::ChevronRight, FAINT),
        "Collapsed disclosure",
        "Ran 6 commands and read 5 files",
    ),
    Specimen(
        Svg(Icon::ChevronDown, FAINT),
        "Expanded disclosure",
        "Asked 1 question · Answered",
    ),
    Specimen(
        Small(Icon::Copy, DIM, crate::theme::icon::SMALL),
        "Code header · hover or keyboard focus",
        "Copy code",
    ),
    Specimen(
        Small(Icon::ChevronDown, DIM, GUTTER_CHEVRON),
        "Truncated tool output or diff",
        "Show more",
    ),
    Specimen(
        Small(Icon::ChevronDown, DIM, 14.0),
        "Scrolled above latest",
        "Jump to latest",
    ),
    Specimen(
        Small(Icon::ChevronUp, DIM, crate::theme::icon::ROW),
        "Find bar · previous",
        "Previous match",
    ),
    Specimen(
        Small(Icon::ChevronDown, DIM, crate::theme::icon::ROW),
        "Find bar · next",
        "Next match",
    ),
    Specimen(
        Small(Icon::X, DIM, crate::theme::icon::ROW),
        "Find bar · close",
        "Close search",
    ),
    Specimen(
        Text("…", DIM),
        "Message actions · keyboard focus",
        "Open message actions",
    ),
    Specimen(NoMark, "Approval", "Requested approval · shell"),
    Specimen(
        NoMark,
        "Folded turn · done (no status dot)",
        "Check the pairing flow",
    ),
    Specimen(
        NoMark,
        "Text-only dividers",
        "Earlier messages compacted for the model",
    ),
    Specimen(
        NoMark,
        "Plain user or assistant message",
        "The server is running API 11.",
    ),
];

pub(super) fn show(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, width: f32) {
    let page = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S24)
        .padding(Edges::all(space::S12));
    ui.container(Id::new("feed-icons"), &page, |ui| {
        ui.container(Id::new("intro"), &Style::column().gap(space::S4), |ui| {
            ui.label(Id::new("title"), "Feed icon reference", &styles.title, true);
            ui.label(
                Id::new("subtitle"),
                "Desk’s actual glyphs and palette, beside sample transcript text. Examples are synthetic; no tools run.",
                &styles.small,
                true,
            );
        });
        let events = ("Transcript events", "Markers for events and notes.", EVENTS);
        let tools = ("Tool calls", "The kind glyph stays put as a call changes state. Unclassified tools use a wrench.", TOOLS);
        let states = ("Statuses", "Marks that change with state, including the color of a failed call.", STATES);
        let controls = ("Controls & text-only rows", "Disclosure and copy are actions. Blank cells show rows without a dedicated glyph.", CONTROLS);
        // Leave room for both the enclosing gallery's and this page's padding.
        let available = (width - 4.0 * space::S12 - space::S12).max(0.0);
        if available >= 1152.0 {
            let lane = (available - space::S24) / 2.0;
            let grid = Style::row().size(Sizing::GROW, Sizing::FIT).gap(space::S24);
            ui.container(Id::new("grid"), &grid, |ui| {
                let column = Style::column().size(Sizing::Fixed(lane), Sizing::FIT).gap(space::S24);
                ui.container(Id::new("left"), &column, |ui| {
                    section(ui, styles, marks, events, lane);
                    section(ui, styles, marks, states, lane);
                });
                ui.container(Id::new("right"), &column, |ui| {
                    section(ui, styles, marks, tools, lane);
                    section(ui, styles, marks, controls, lane);
                });
            });
        } else {
            for group in [events, tools, states, controls] {
                section(ui, styles, marks, group, available.min(760.0));
            }
        }
    });
}

fn section(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    (title, caption, specimens): (&str, &str, &[Specimen]),
    width: f32,
) {
    let section = Style::column()
        .size(Sizing::Fixed(width), Sizing::FIT)
        .gap(space::S8);
    ui.container(Id::new(title), &section, |ui| {
        ui.container(
            Id::new("heading"),
            &Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S2),
            |ui| {
                ui.label(Id::new("title"), title, &styles.ui_strong, true);
                ui.label(Id::new("caption"), caption, &styles.small, true);
            },
        );
        let table = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("table"), &table, |ui| {
            for (index, specimen) in specimens.iter().enumerate() {
                row(ui, styles, marks, index, specimen, width);
            }
        });
    });
}

fn row(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    index: usize,
    specimen: &Specimen,
    width: f32,
) {
    let Specimen(mark, event, example) = *specimen;
    let narrow = width < 540.0;
    let mut row = Style::row()
        .size(Sizing::Fixed(width), Sizing::FIT)
        .align(Align::Start, Align::Center)
        .gap(space::S12)
        .padding(Edges::all(space::S8));
    if index.is_multiple_of(2) {
        row = row.fill(Paint::indexed(role::BG_SIDE));
    }
    ui.container(Id::new("row").with(index as u64), &row, |ui| {
        let square = Style::row()
            .size(Sizing::Fixed(24.0), Sizing::Fixed(24.0))
            .align(Align::Center, Align::Center);
        ui.container(Id::new("mark-cell"), &square, |ui| {
            let icon = match mark {
                Svg(icon, ink) => {
                    let size = if matches!(icon, Icon::ChevronDown | Icon::ChevronRight) {
                        GUTTER_CHEVRON
                    } else {
                        GUTTER_KIND
                    };
                    Some((icon, ink, size))
                }
                Small(icon, ink, size) => Some((icon, ink, size)),
                Tool(name, state) => {
                    let (icon, ink) = tool::mark(name, state);
                    Some((icon, ink, GUTTER_KIND))
                }
                Dot(ink) => {
                    let dot = Style::row()
                        .size(Sizing::Fixed(6.0), Sizing::Fixed(6.0))
                        .radius(3.0)
                        .fill(Paint::indexed(ink));
                    ui.container(Id::new("dot"), &dot, |_| {});
                    None
                }
                Text(glyph, ink) => {
                    let mut style = styles.small;
                    style.paint = Paint::indexed(ink);
                    ui.label(Id::new("glyph"), glyph, &style, false);
                    None
                }
                NoMark => None,
            };
            if let Some((icon, ink, size)) = icon {
                icons::declare(ui, marks, Id::new("glyph"), icon, size, ink);
            }
        });
        let labels = if narrow {
            Style::column()
        } else {
            Style::row()
        }
        .size(Sizing::GROW, Sizing::FIT)
        .align(
            Align::Start,
            if narrow { Align::Start } else { Align::Center },
        )
        .gap(if narrow { space::S2 } else { space::S16 });
        ui.container(Id::new("labels"), &labels, |ui| {
            let name = Style::column().size(
                if narrow {
                    Sizing::GROW
                } else {
                    Sizing::Fixed(242.0)
                },
                Sizing::FIT,
            );
            ui.container(Id::new("event-cell"), &name, |ui| {
                ui.label(Id::new("event"), event, &styles.ui_medium, true);
            });
            ui.label(Id::new("example"), example, &styles.small, true);
        });
    });
}
