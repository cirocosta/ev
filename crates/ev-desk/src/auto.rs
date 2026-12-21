//! The scripted runs: `showcase --auto` and the hidden `--auto-real`.
//!
//! `showcase --auto` steers the real window through phases on firehose
//! data, with no human, and prints one line per phase: frames drawn,
//! missed refreshes, UI-thread CPU percentiles, allocations per frame,
//! placeholders, and the hub's numbers. Each phase runs on its own world
//! (its own firehose and hub, built by [`Desk::restart`]), so the load of
//! one does not leak into the next. With `--screenshot DIR` it first takes
//! PNG screenshots of the main states in light and dark. With
//! `EV_DESK_LAYOUT=DIR` each pose also writes its laid-out tree as JSON
//! (`ev_ui::Driver::layout_json`), and `EV_DESK_GUIDES=boxes,padding,
//! gaps,baselines,grid` (or `1`) paints layout guides over each pose.
//!
//! Nothing here sends OS input: the phases move the views through the
//! window's public methods, so there is no input-to-present latency to
//! report.
//!
//! The run exits non-zero if an idle phase drew a frame, or a world did
//! not settle.

// the run reports counts and times as floats; steps are small
#![allow(clippy::cast_precision_loss, clippy::too_many_lines)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_host::Time;
use ev_live::RowBody;
use ev_live::row::model::BlockKind;
use ev_live::{Firehose, Params, SessionKey, Source, Status};
use ev_ui::surface::Anchor;
use ev_ui::{Guides, Ui};

#[cfg(all(test, target_os = "macos"))]
mod changes_capture;
#[cfg(all(test, target_os = "macos"))]
mod commentary_capture;
#[cfg(all(test, target_os = "macos"))]
mod composer_anchor;
mod expanded_preview;
mod explorer_find;
#[cfg(all(test, target_os = "macos"))]
mod home_directory_capture;
#[cfg(all(test, target_os = "macos"))]
mod inline_mermaid_capture;
#[cfg(all(test, target_os = "macos"))]
mod json_capture;
mod mcp;
mod missing;
#[cfg(all(test, target_os = "macos"))]
mod offscreen;
#[cfg(all(test, target_os = "macos"))]
mod pending_workspace_capture;
#[cfg(all(test, target_os = "macos"))]
mod profiler_capture;
#[cfg(all(test, target_os = "macos"))]
mod pulls_capture;
mod recovery;
#[cfg(all(test, target_os = "macos"))]
mod sidebar_capture;
#[cfg(all(test, target_os = "macos"))]
mod tab_strip_capture;
#[cfg(all(test, target_os = "macos"))]
mod transcript_capture;
mod waits;

use crate::app::{Desk, Setup};
use crate::chrome::attach::State;
use crate::chrome::composer::Outcome;
use crate::chrome::memory::Scene as MemoryScene;
use crate::cli::Showcase;
use crate::meter::{FrameSample, Script};
use crate::settings::Tab;
use crate::showcase;
use crate::window::write_png;

/// A world: one firehose and what the window opens on it.
#[derive(Copy, Clone, PartialEq)]
struct World {
    sessions: usize,
    summary: f64,
    follows: usize,
    events: f64,
    replay: usize,
    /// Live events are paused: only the replay arrives.
    paused: bool,
    approval_every: u32,
    question_every: u32,
    /// A hand-made world instead of the firehose's sessions.
    staged: Staging,
}

/// A hand-made world, for the screenshots that need a known state.
#[derive(Copy, Clone, PartialEq)]
enum Staging {
    /// The firehose's sessions.
    No,
    /// a synthetic absent session, through the normal Missing grace.
    Missing,
    /// One session with a long prompt and a tall older answer.
    Messages,
    /// The sidebar's marks.
    Roster,
    /// The sidebar's marks, and notifications in the inbox.
    Inbox,
    /// The sidebar's marks, and an inbox with nothing in it.
    InboxEmpty,
    /// An approval for a long shell command.
    AskCommand,
    /// An approval for an edit of a file with a long path.
    AskEdit,
    /// An approval of a long command that the reader approved.
    AskApproved,
    /// A shell process followed over turns: one merged surface.
    Shell,
    /// Messages with image attachments and a file chip.
    Attachments,
    /// An answer with Mermaid diagrams and an SVG picture.
    Diagrams,
    /// A session whose turn runs.
    Running,
    /// A session whose turn runs, controlled by a terminal.
    Controlled,
    /// An answer whose links the server marked.
    Refs,
    /// A running session with inputs that wait to run.
    Waiting,
    /// A session that was closed.
    Closed,
    /// A session that waits for the answers to two questions.
    Asking,
    /// A session in work and the records of the Archives page.
    Archived,
    /// A turn whose prompt changed while it ran.
    Prompted,
    /// A finished turn of reads, edits and a command.
    Detailed,
    /// The same, with a goal.
    DetailedGoal,
    /// An answer with tables.
    Tabled,
    /// Plan mode with a presented plan.
    Planning,
    /// A session that met and keeps facts of memory, and a suggestion.
    Memory,
    /// A session that met no memory and keeps none.
    MemoryEmpty,
    /// A machine refresh held or refused after its chart history fills.
    MachineRefresh(bool),
    /// A staged feed of one part of the feed's parity page.
    Feed(crate::staged_feed::FeedWorld),
    /// A session whose time the Timeline shows.
    Timed(crate::staged::TimelineWorld),
}

impl World {
    fn params(&self) -> Params {
        Params {
            seed: 7,
            sessions: self.sessions,
            summary_changes_per_sec: self.summary,
            replay_events: self.replay,
            events_per_sec: self.events,
            approval_every: self.approval_every,
            question_every: self.question_every,
            client: "firehose".into(),
            rich: true,
        }
    }

    /// The firehose and the sessions to open, with live events paused
    /// before any follow can start when the world asks.
    fn build(&self) -> (Arc<dyn Source>, Arc<Firehose>, Vec<SessionKey>) {
        if self.staged != Staging::No {
            // the firehose is not in use: a world of no sessions
            let idle = Arc::new(Firehose::new(Params {
                sessions: 0,
                ..self.params()
            }));
            return match self.staged {
                Staging::Missing => one(missing::source(), idle),
                Staging::Messages => {
                    let (source, key) = crate::staged::messages();
                    (Arc::new(source), idle, vec![key])
                }
                Staging::AskCommand | Staging::AskEdit | Staging::AskApproved => {
                    let (source, key) = crate::staged::approval(
                        self.staged == Staging::AskEdit,
                        self.staged == Staging::AskApproved,
                    );
                    (Arc::new(source), idle, vec![key])
                }
                Staging::Shell => one(crate::staged::shell(), idle),
                Staging::Attachments => one(crate::staged::attachments(), idle),
                Staging::Diagrams => one(crate::staged::diagrams(), idle),
                Staging::Running => one(crate::staged::running(""), idle),
                Staging::Controlled => one(crate::staged::running("terminal-1"), idle),
                Staging::Refs => one(crate::staged::refs(), idle),
                Staging::Waiting => one(crate::staged::waiting(), idle),
                Staging::Closed => one(crate::staged::closed(), idle),
                Staging::Asking => one(crate::staged::asking(), idle),
                Staging::Prompted => one(crate::staged::prompted(), idle),
                Staging::Detailed => one(crate::staged::detailed(false), idle),
                Staging::DetailedGoal => one(crate::staged::detailed(true), idle),
                Staging::Tabled => one(crate::staged::tabled(), idle),
                Staging::Planning => one(crate::staged::planning(), idle),
                Staging::Memory => one(crate::staged::remembering(false), idle),
                Staging::MemoryEmpty => one(crate::staged::remembering(true), idle),
                Staging::MachineRefresh(refused) => {
                    let (source, key) = crate::staged::remembering(false);
                    one((source.with_machine_refresh(refused), key), idle)
                }
                Staging::Feed(world) => one(crate::staged_feed::staged(world), idle),
                Staging::Timed(world) => one(crate::staged::timeline(world), idle),
                Staging::Archived => (Arc::new(crate::staged::archived()), idle, Vec::new()),
                Staging::Inbox => {
                    let staged =
                        crate::staged::roster().with_notifications(crate::staged::notifications());
                    (Arc::new(staged), idle, Vec::new())
                }
                Staging::InboxEmpty => {
                    let staged = crate::staged::roster().with_notifications(Vec::new());
                    (Arc::new(staged), idle, Vec::new())
                }
                _ => (Arc::new(crate::staged::roster()), idle, Vec::new()),
            };
        }
        let firehose = Arc::new(Firehose::new(self.params()));
        if self.paused {
            firehose.pause_live();
        }
        let keys = showcase::follows(&firehose, self.follows);
        (firehose.clone(), firehose, keys)
    }
}

/// A staged source, the idle firehose, and the one session to open.
fn one(
    (source, key): (crate::staged::Staged, SessionKey),
    idle: Arc<Firehose>,
) -> (Arc<dyn Source>, Arc<Firehose>, Vec<SessionKey>) {
    (Arc::new(source), idle, vec![key])
}

/// Nothing changes in view: a still world.
const STILL: World = World {
    sessions: 5000,
    summary: 0.0,
    follows: 4,
    events: 2000.0,
    replay: 20_000,
    paused: true,
    approval_every: 0,
    question_every: 0,
    staged: Staging::No,
};
/// The roster, with notifications in the inbox.
const INBOX: World = World {
    staged: Staging::Inbox,
    ..ROSTER
};
/// The records of the Archives page.
const ARCHIVED: World = World {
    staged: Staging::Archived,
    ..ROSTER
};
/// The roster, with an empty inbox.
const INBOX_EMPTY: World = World {
    staged: Staging::InboxEmpty,
    ..ROSTER
};
/// Traffic everywhere: the directory churns and four follows stream.
const BUSY: World = World {
    summary: 2000.0,
    paused: false,
    ..STILL
};
/// One long session.
const LONG: World = World {
    follows: 1,
    replay: 100_000,
    paused: true,
    ..STILL
};
/// The design's biggest session.
const HUGE: World = World {
    follows: 1,
    replay: 300_000,
    paused: true,
    ..STILL
};
/// `desk.firehose`: 5,000 sessions whose summaries change, 4 tabs
/// streaming, 100,000 events a second in all.
const FIREHOSE: World = World {
    events: 25_000.0,
    summary: 2000.0,
    paused: false,
    ..STILL
};
/// One session of three turns: a tall older answer, a long last prompt.
const MESSAGES: World = World {
    sessions: 2,
    follows: 1,
    replay: 0,
    staged: Staging::Messages,
    ..STILL
};
/// A session that waits for an approval of a long command.
const ASK_COMMAND: World = World {
    staged: Staging::AskCommand,
    ..MESSAGES
};
/// A session that waits for an approval of an edit of a long path.
const ASK_EDIT: World = World {
    staged: Staging::AskEdit,
    ..MESSAGES
};
/// A session whose approval of a long command was approved.
const ASK_APPROVED: World = World {
    staged: Staging::AskApproved,
    ..MESSAGES
};
/// Two finished turns of a session for the Timeline.
const TIMED: World = World {
    staged: Staging::Timed(crate::staged::TimelineWorld::Normal),
    ..MESSAGES
};
/// The same session with a turn that runs.
const TIMED_RUNNING: World = World {
    staged: Staging::Timed(crate::staged::TimelineWorld::Running),
    ..MESSAGES
};
/// A session that has done nothing yet.
const TIMED_EMPTY: World = World {
    staged: Staging::Timed(crate::staged::TimelineWorld::Empty),
    ..MESSAGES
};
const TIMED_DENSE: World = World {
    staged: Staging::Timed(crate::staged::TimelineWorld::Dense),
    ..TIMED
};
/// A shell process followed over two turns.
const SHELL: World = World {
    staged: Staging::Shell,
    ..MESSAGES
};
/// Images and a file attached to messages.
const ATTACHMENTS: World = World {
    staged: Staging::Attachments,
    ..MESSAGES
};
/// An answer with diagrams.
const DIAGRAMS: World = World {
    staged: Staging::Diagrams,
    ..MESSAGES
};
/// A turn that runs.
const RUNNING: World = World {
    staged: Staging::Running,
    ..MESSAGES
};
/// A turn that runs under another client's control.
const CONTROLLED: World = World {
    staged: Staging::Controlled,
    ..MESSAGES
};
/// A turn that runs, with inputs that wait.
const WAITING: World = World {
    staged: Staging::Waiting,
    ..MESSAGES
};
/// A turn whose prompt was recorded twice.
const PROMPTED: World = World {
    staged: Staging::Prompted,
    ..MESSAGES
};
/// A finished turn of reads, edits and a command.
const DETAILED: World = World {
    staged: Staging::Detailed,
    ..MESSAGES
};
/// The same with a goal.
const DETAILED_GOAL: World = World {
    staged: Staging::DetailedGoal,
    ..MESSAGES
};
/// A session's memory: facts it met and keeps, and a suggestion.
const MEMORY: World = World {
    staged: Staging::Memory,
    ..MESSAGES
};
/// A session that met no memory.
const MEMORY_EMPTY: World = World {
    staged: Staging::MemoryEmpty,
    ..MESSAGES
};
/// Plan mode with a presented plan.
const PLANNING: World = World {
    staged: Staging::Planning,
    ..MESSAGES
};
/// The rows around turns: end lines, a missing key, notes.
const FEED_TURNS: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Turns),
    ..MESSAGES
};
/// Answers: interrupted, Markdown, and one that streams.
const FEED_ANSWERS: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Answers),
    ..MESSAGES
};
/// Tool calls by outcome, a diff, remote tools, a running plan.
const FEED_TOOLS: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Tools),
    ..MESSAGES
};
/// Shell calls whose lines preview their scripts.
const FEED_SHELL: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Shell),
    ..MESSAGES
};
/// Activity groups and thoughts.
const FEED_GROUPS: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Groups),
    ..MESSAGES
};
/// The complete recovery guidance of a connection without a key.
const FEED_CREDENTIALS: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Credentials),
    ..MESSAGES
};
const FEED_APPROVALS: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Approvals),
    ..MESSAGES
};
const FEED_QUESTIONS: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Questions),
    ..MESSAGES
};
/// synthetic MCP approval labels with all commands refused.
const FEED_MCP: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::McpApprovals),
    ..MESSAGES
};
const FEED_RECALLS: World = World {
    staged: Staging::Feed(crate::staged_feed::FeedWorld::Recalls),
    ..MESSAGES
};
const RECOVERY: World = World {
    sessions: 3,
    follows: 1,
    replay: 24,
    ..CALM
};
const MISSING: World = World {
    staged: Staging::Missing,
    ..MESSAGES
};
/// An answer with tables.
const TABLED: World = World {
    staged: Staging::Tabled,
    ..MESSAGES
};
/// A session that asks two questions.
const ASKING: World = World {
    staged: Staging::Asking,
    ..MESSAGES
};
/// A closed session.
const CLOSED: World = World {
    staged: Staging::Closed,
    ..MESSAGES
};
/// An answer with marked links.
const REFS: World = World {
    staged: Staging::Refs,
    ..MESSAGES
};
/// The sidebar with a mark of every kind.
const ROSTER: World = World {
    sessions: 9,
    follows: 0,
    replay: 0,
    staged: Staging::Roster,
    ..STILL
};
/// A small world that is calm enough to look at.
const CALM: World = World {
    sessions: 300,
    follows: 4,
    replay: 400,
    ..STILL
};
/// A session that asks questions.
const QUESTIONING: World = World {
    sessions: 60,
    follows: 1,
    events: 60.0,
    replay: 60,
    paused: false,
    question_every: 2,
    ..STILL
};
/// Many tabs.
const TABS: World = World {
    sessions: 300,
    follows: 12,
    replay: 300,
    ..STILL
};

#[derive(Copy, Clone, PartialEq)]
enum Kind {
    /// Nothing is asked for: no frame may be drawn.
    Idle,
    /// Like `Idle`, with the sidebar hidden and Settings covering the
    /// feed, so every traffic is off screen.
    IdleHidden,
    /// Frames at the display's rate, the feed at its tail.
    Steady,
    /// Scrolling up through the feed.
    Scroll(f32),
    /// Switching tabs.
    Tabs,
    /// Scrolling the sidebar.
    Sidebar,
    /// Opening a session.
    Open,
    /// Everything at once.
    Mixed,
}

struct Def {
    name: &'static str,
    /// The world to start, or `None` to keep the last one.
    world: Option<World>,
    kind: Kind,
    seconds: f64,
}

const PHASES: [Def; 10] = [
    Def {
        name: "idle (paused follows, still directory)",
        world: Some(STILL),
        kind: Kind::Idle,
        seconds: 2.0,
    },
    Def {
        name: "idle (all traffic off screen)",
        world: Some(BUSY),
        kind: Kind::IdleHidden,
        seconds: 2.0,
    },
    Def {
        name: "steady streaming, active tab",
        world: Some(BUSY),
        kind: Kind::Steady,
        seconds: 3.0,
    },
    Def {
        name: "scroll up 2000 px/s",
        world: Some(LONG),
        kind: Kind::Scroll(2000.0),
        seconds: 3.0,
    },
    Def {
        name: "fling up 40000 px/s",
        world: None,
        kind: Kind::Scroll(40_000.0),
        seconds: 2.5,
    },
    Def {
        name: "tab switch every 250 ms",
        world: Some(BUSY),
        kind: Kind::Tabs,
        seconds: 3.0,
    },
    Def {
        name: "sidebar 3000 px/s, summaries churn",
        world: None,
        kind: Kind::Sidebar,
        seconds: 3.0,
    },
    Def {
        name: "open a 300,000-event session",
        world: Some(HUGE),
        kind: Kind::Open,
        seconds: 6.0,
    },
    Def {
        name: "desk.firehose (100,000 events/s)",
        world: Some(FIREHOSE),
        kind: Kind::Mixed,
        seconds: 5.0,
    },
    Def {
        name: "steady streaming after the load",
        world: None,
        kind: Kind::Steady,
        seconds: 2.0,
    },
];

/// How a Markdown file tab is posed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PreviewPose {
    /// A README as its preview: headings, prose, a list, a table, code
    /// and a diagram.
    Readme,
    /// A plan document with a front matter, as its preview.
    Plan,
    /// The editor palette on a known fence beside a plain fallback.
    Code,
    /// The README in the editor, under its "Edit | Preview" header.
    Editor,
    /// A list over the preview's container budget, with Edit.
    Refused,
    /// An oversized diagram's source and the accepted text after it.
    SourceFallback,
}

/// The README of the preview poses.
pub const PREVIEW_README: &str = "# ev\n\n\
ev runs coding-agent sessions on servers you own. The viewer shows a \
session's *conversation*, its **changes** and its files, and this \
README in a preview drawn by the same code as an answer.\n\n\
## Install\n\n\
1. Build the workspace with `make install`.\n\
2. Start a server with `ev serve`.\n\
3. Open the viewer and pick a machine.\n\n\
| Command | What it does |\n| --- | --- |\n\
| `ev serve` | Runs the server |\n| `ev-view` | Opens the viewer |\n| `ev ls` | Lists sessions |\n\n\
## How it fits\n\n\
```mermaid\nflowchart LR\n    V[Viewer] --> S[Server]\n    S --> A[Agent]\n```\n\n\
```sh\nmake install BINDIR=/tmp/ev/bin\n```\n\n\
> The server owns each session's journal; the viewer derives what it shows.\n\n\
See [the guide](https://example.com/guide) or jump back to [Install](#install).\n";

/// The plan document of the preview poses.
pub const PREVIEW_PLAN: &str = "---\ntitle: Release 0.9\nowner: platform\nstatus: in review\n\
tags:\n  - viewer\n  - preview\n---\n# Release 0.9\n\n\
The preview lands in three steps, each behind its own review.\n\n\
- [x] Render the editor's text with the feed's rows\n\
- [ ] Links and headings\n- [ ] Limits and images\n";

/// Code colors and the plain fallback in a narrow file preview.
pub const PREVIEW_CODE: &str = "# Code fences\n\n\
## Rust\n\n\
```rust\n// A shared example\npub fn greet() -> &'static str {\n    \"hello\"\n}\n```\n\n\
## Unknown language\n\n\
```other\npub fn greet() -> &'static str { \"hello\" }\n```\n";

/// How the Timeline view is posed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimelinePose {
    /// The whole session, a shell command picked.
    Whole,
    /// A slice zoomed into.
    Zoomed,
    /// Subagent details on.
    Details,
    /// As it opens: nothing picked.
    Plain,
    /// A subpixel operation picked in a whole-session overview.
    Dense,
    /// The same operation zoomed to its exact duration.
    DenseZoom,
}

/// How a screenshot is arranged.
#[derive(Copy, Clone)]
enum Pose {
    /// synthetic Missing reason in the Details view.
    MissingDetails,
    /// synthetic provider recovery or unknown-origin refusal.
    Recovery(bool),
    /// The Timeline view, as [`TimelinePose`] says.
    Timeline(TimelinePose),
    /// A Markdown file tab, as [`PreviewPose`] says.
    MdPreview(PreviewPose),
    /// A ready Mermaid diagram fitted independently to the window.
    ExpandedPreview,
    /// As the world opens: the view is at the latest message.
    Plain,
    /// An answer with a list and a code block.
    Markdown,
    /// A tool group open, with a call's output under it.
    Group,
    /// A file change.
    Diff,
    /// Scrolled up from the end, so the jump button shows.
    ScrolledUp,
    /// The approval that waits.
    Approval,
    /// The question that waits.
    Question,
    /// synthetic history and an accepted approval awaiting its journal.
    FeedApprovals,
    /// synthetic completed disclosures and historical read-only waiting.
    FeedQuestions,
    /// synthetic MCP labels, a long pending header and relayed fallback.
    FeedMcp,
    /// The first historical recall opened.
    RecallExpanded,
    /// The sidebar hidden.
    NoSidebar,
    /// The notification panel open.
    InboxOpen,
    /// The bell with its count, the panel shut.
    InboxBell,
    /// The Settings page.
    Settings,
    /// The Settings page on a tab (and, for Shortcuts, a key being
    /// recorded that another command holds).
    SettingsTab(crate::settings::Tab, bool),
    /// Every button kind and state, side by side.
    Buttons,
    /// The Home layout prototypes, at one variant.
    HomeLab(usize),
    /// Settings > Providers on a chat connection, with the API key field
    /// in one of its states (a fake key only).
    SettingsKey(KeyShot),
    /// The Archives page.
    Archives,
    /// The Archives page with three records checked.
    ArchivesChecked,
    /// The Archives page with its delete dialog over three records.
    ArchivesDelete,
    /// The long last prompt opened.
    PromptOpen,
    /// From the top: the turn header's Prompt control, an older answer
    /// that is cut.
    Top,
    /// The first turn folded to its line.
    TurnFolded,
    /// A search for `deploy`, the first match shown.
    Search,
    /// The find bar over the feed, searching `the`, on the second of two
    /// matches of one line: the current match beside an ordinary one.
    FindStep,
    /// Compact on, over the tool group.
    Compact,
    /// The failed group in the activity fixture, opened individually.
    ActivityGroupOpen,
    /// The merged shell surface of the first process opened: its status,
    /// its command and the preview of its output.
    ShellOpen,
    /// The surface open with its original observations open too.
    ShellOriginals,
    /// The image preview over the window, on the first thumbnail; true pinches in.
    Preview(bool),
    /// The `n`th Mermaid diagram of the answer, as a drawing.
    Diagram(usize),
    /// The same diagram showing its source.
    DiagramSource(usize),
    /// The SVG picture of the answer.
    Svg,
    /// A synthetic room publication over an ordinary typed draft.
    Voice(crate::voice::Phase),
    /// The canvas over the window: an arrow, and a label being typed in
    /// place on the sheet.
    CanvasLabel,
    /// Text in the field of the composer.
    Typed,
    /// Missing-key recovery and its ordinary summary: prompt or /compact.
    Credentials(bool),
    /// Long selected picker names in a narrow composer footer.
    Footer,
    /// Enter pressed once while another client controls the session.
    Takeover,
    /// Images above the box in every state: ready, uploading, preparing,
    /// failed.
    Chips,
    /// Two images ready and a message typed.
    ChipsReady,
    /// The links of the answer followed: the shell run it cites, a file.
    Links,
    /// As it opens, once the inputs that wait have lines.
    Waiting,
    /// The model picker open, once the server's lists came.
    ModelMenu,
    /// The right panel's Prompt page, once the prompt arrived.
    PromptPage,
    /// The question panel on its second query, a pick made on the first.
    QuestionSecond,
    /// The question panel on its first query, an option picked.
    QuestionFirst,
    /// The effort picker open, with a model and an effort staged.
    EffortMenu,
    /// The right panel's Details tab.
    Details,
    /// The same with every section open.
    DetailsOpen,
    /// The Details tab with Linked sessions and Tools open, and the calls
    /// of the most used tool listed.
    DetailsCalls,
    /// The Details title editor with an optional staged save error.
    DetailsTitleEdit(Option<&'static str>),
    /// The Files tab with `crates` and `crates/app` opened.
    Files,
    /// A Rust file in a file tab, NORMAL mode.
    FileNormal,
    /// The same with a line typed: INSERT mode and the dirty mark.
    FileInsert,
    /// The same after a save the server refused as stale.
    FileConflict,
    /// A find over numbers and a constant.
    FileFind,
    /// A file the server will not serve as text.
    FileBinary,
    /// The draft editor open on a message, NORMAL mode.
    DraftOpen,
    /// The same with a line typed: INSERT mode and the dirty mark.
    DraftInsert,
    /// The same after a save refused because the box changed.
    DraftConflict,
    /// The palette open on its suggestions.
    Palette,
    /// The palette with `toggle` typed.
    PaletteTyped,
    /// The box holding `/`: the chips of every command.
    Slash,
    /// The box holding `/f`, the second chip highlighted.
    SlashTyped,
    /// The sidebar's search box focused, with a query in it.
    SidebarSearch,
    /// The effort picker's button with the keyboard on it.
    PickerEffort,
    /// The model picker's button with the keyboard on it.
    PickerModel,
    /// A terminal tab on the synthetic shell, in a state of its own.
    Terminal(Scene),
    /// The Plan line of a plan that is ready.
    PlanReady,
    /// The Plan line of a plan whose file changed after it was presented.
    PlanChanged,
    /// The Plan line when the draft file is missing.
    PlanMissing,
    /// The conversation shown, with Files, Details and a file in the strip.
    StripViews,
    /// More tabs than the strip holds, the last file shown.
    StripOverflow,
    /// The view menu open, the keyboard on its second row.
    ViewMenu,
    /// The Files view, two folders open.
    FilesView,
    /// Filename find reveals a hit in a long expanded synthetic tree.
    ExplorerFind,
    /// The Details view.
    DetailsView,
    /// The strip over Home.
    HomePage,
    /// The conversation with the sidebar collapsed.
    Collapsed,
    /// The sidebar at its least width (200), which moves the navigation
    /// to a row of its own.
    SidebarNarrow,
    /// A session open: its row on the selected card, the second line in
    /// the ink that reads there.
    SidebarCards,
    /// Home, in a state of its own.
    Home(HomeScene),
    /// The Details view's Memory section, listed, in a scene.
    Memory(crate::chrome::memory::Scene),
    /// The machine page of `alpha`, its memory listed.
    Machine,
    /// The machine page with an explicit refresh held or refused.
    MachineRefresh(bool),
    /// The machine's memory after its endpoint changed.
    MachineMemory(MemoryScene),
    /// A project's page with the memory of its one repository, listed.
    Project,
}

/// What a pose of Home shows.
#[derive(Copy, Clone)]
enum HomeScene {
    /// Nothing typed: the box and the line under it.
    Empty,
    /// A query typed: the picker under the box.
    Picker,
    /// The same, one machine's catalog failed: its line under the rows.
    PickerFailed,
    /// Two mentions taken, words after them, the line naming them.
    Chips,
    /// Sources typed into the box: pills in the sentence.
    Pills,
    /// A source token being typed: the strip says what it is.
    Typing,
    /// A reference that does not read, the caret past it.
    Broken,
    /// Sent: the server prepares the session, the box takes more words.
    Preparing,
    /// The server refused: the words stay, a line says why, Retry.
    Failed,
}

/// The states of the API key field the poses show.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum KeyShot {
    /// A key typed, the field not focused: bullets.
    Resting,
    /// The same with the keyboard in the field.
    Focused,
    /// The key shown, with Hide in place of Reveal.
    Revealed,
    /// Set key is out: the page waits for the server.
    Pending,
    /// The server has the key: the field is empty and the page says so.
    Saved,
    /// The server refused: the typed key stays, masked, with the reason.
    Failed,
}

/// What a terminal pose shows.
#[derive(Copy, Clone)]
enum Scene {
    /// The 16 ANSI colors, the 256-color cube and true color.
    Colors,
    /// Box drawing, wide CJK and emoji.
    Boxes,
    /// A restored terminal the server does not have: the tab says so and
    /// offers Reconnect.
    Gone,
    /// The shell died on a signal: its last screen and the note.
    Signal,
    /// A second terminal beside the first, both in the strip.
    Two,
}

impl Scene {
    /// What the shell is told once it is live, if anything.
    const fn typed(self) -> &'static str {
        match self {
            Scene::Colors => "colors\n",
            Scene::Boxes => "boxes\n",
            Scene::Signal => "echo build finished\nkill\n",
            Scene::Two => "echo second shell\n",
            Scene::Gone => "",
        }
    }

    /// Whether the terminal shows what the scene is about.
    fn shown(self, desk: &Desk) -> bool {
        let Some(tab) = desk.terms().shown_tab() else {
            return false;
        };
        let snap = tab.snapshot();
        let has = |text: &str| snap.lines().any(|l| l.text.contains(text));
        match self {
            Scene::Colors => snap.status.is_live() && has("text text"),
            Scene::Boxes => snap.status.is_live() && has("\u{2502} cell"),
            Scene::Gone => matches!(snap.status, ev_live::terminal::Status::Lost(_)),
            Scene::Signal => snap.status == ev_live::terminal::Status::Exited,
            Scene::Two => snap.status.is_live() && has("second shell") && desk.terms().len() == 2,
        }
    }
}

struct Shot {
    name: &'static str,
    world: World,
    dark: bool,
    pose: Pose,
    /// The window's size for this pose; `None` keeps the default.
    size: Option<(f32, f32)>,
}

/// A pose in a window of another size. These come last in the table: the
/// window goes back to its size when the poses are done.
const fn sized(name: &'static str, world: World, dark: bool, pose: Pose, size: (f32, f32)) -> Shot {
    Shot {
        name,
        world,
        dark,
        pose,
        size: Some(size),
    }
}

const fn shot(name: &'static str, world: World, dark: bool, pose: Pose) -> Shot {
    Shot {
        name,
        world,
        dark,
        pose,
        size: None,
    }
}

static SHOTS: &[Shot] = &[
    shot("01-feed-light", CALM, false, Pose::Plain),
    shot("02-feed-dark", CALM, true, Pose::Plain),
    shot("03-markdown-light", CALM, false, Pose::Markdown),
    shot("04-markdown-dark", CALM, true, Pose::Markdown),
    shot("05-tool-group-light", CALM, false, Pose::Group),
    shot("06-tool-group-dark", CALM, true, Pose::Group),
    shot("07-diff-light", CALM, false, Pose::Diff),
    shot("08-diff-dark", CALM, true, Pose::Diff),
    shot(
        "09-approval-command-light",
        ASK_COMMAND,
        false,
        Pose::Approval,
    ),
    shot(
        "10-approval-command-dark",
        ASK_COMMAND,
        true,
        Pose::Approval,
    ),
    shot("11-question-light", QUESTIONING, false, Pose::Question),
    shot("12-question-dark", QUESTIONING, true, Pose::Question),
    shot("13-scrolled-up-dark", CALM, true, Pose::ScrolledUp),
    shot("14-sidebar-hidden-dark", CALM, true, Pose::NoSidebar),
    shot("15-settings-light", CALM, false, Pose::Settings),
    shot("16-twelve-tabs-dark", TABS, true, Pose::Plain),
    shot("17-scrolled-up-light", CALM, false, Pose::ScrolledUp),
    shot("18-long-prompt-folded-light", MESSAGES, false, Pose::Plain),
    shot("19-long-prompt-folded-dark", MESSAGES, true, Pose::Plain),
    shot("20-long-prompt-open-dark", MESSAGES, true, Pose::PromptOpen),
    shot(
        "21-older-answer-view-more-light",
        MESSAGES,
        false,
        Pose::Top,
    ),
    shot("22-older-answer-view-more-dark", MESSAGES, true, Pose::Top),
    shot("23-turn-folded-light", MESSAGES, false, Pose::TurnFolded),
    shot("24-search-matches-dark", MESSAGES, true, Pose::Search),
    shot("25-search-matches-light", MESSAGES, false, Pose::Search),
    shot("26-compact-on-dark", CALM, true, Pose::Compact),
    shot("27-sidebar-marks-dark", ROSTER, true, Pose::Plain),
    shot("28-sidebar-marks-light", ROSTER, false, Pose::Plain),
    shot("29-approval-edit-light", ASK_EDIT, false, Pose::Approval),
    shot("30-approval-edit-dark", ASK_EDIT, true, Pose::Approval),
    shot("31-shell-folded-light", SHELL, false, Pose::Top),
    shot("32-shell-folded-dark", SHELL, true, Pose::Top),
    shot("33-shell-open-light", SHELL, false, Pose::ShellOpen),
    shot("34-shell-open-dark", SHELL, true, Pose::ShellOpen),
    shot("35-shell-originals-dark", SHELL, true, Pose::ShellOriginals),
    shot("36-attachments-light", ATTACHMENTS, false, Pose::Top),
    shot("37-attachments-dark", ATTACHMENTS, true, Pose::Top),
    shot("38-preview-dark", ATTACHMENTS, true, Pose::Preview(false)),
    shot("39-preview-light", ATTACHMENTS, false, Pose::Preview(false)),
    shot("preview-zoom-dark", ATTACHMENTS, true, Pose::Preview(true)),
    shot(
        "preview-zoom-light",
        ATTACHMENTS,
        false,
        Pose::Preview(true),
    ),
    shot("canvas-label-light", MESSAGES, false, Pose::CanvasLabel),
    shot("canvas-label-dark", MESSAGES, true, Pose::CanvasLabel),
    shot("40-diagram-light", DIAGRAMS, false, Pose::Diagram(0)),
    shot("41-diagram-dark", DIAGRAMS, true, Pose::Diagram(0)),
    shot(
        "42-diagram-source-dark",
        DIAGRAMS,
        true,
        Pose::DiagramSource(0),
    ),
    shot("43-diagram-wide-light", DIAGRAMS, false, Pose::Diagram(1)),
    shot("44-svg-dark", DIAGRAMS, true, Pose::Svg),
    shot("45-refs-links-dark", REFS, true, Pose::Links),
    shot(
        "46-running-steer-placeholder-dark",
        RUNNING,
        true,
        Pose::Plain,
    ),
    shot("47-running-typed-light", RUNNING, false, Pose::Typed),
    shot("48-takeover-prompt-dark", CONTROLLED, true, Pose::Takeover),
    shot(
        "49-takeover-prompt-light",
        CONTROLLED,
        false,
        Pose::Takeover,
    ),
    shot("50-pending-inputs-light", WAITING, false, Pose::Waiting),
    shot("51-pending-inputs-dark", WAITING, true, Pose::Waiting),
    shot("52-model-menu-light", RUNNING, false, Pose::ModelMenu),
    shot("53-effort-menu-dark", RUNNING, true, Pose::EffortMenu),
    sized(
        "400-live-voice-speaking-narrow-light",
        MESSAGES,
        false,
        Pose::Voice(crate::voice::Phase::Speaking),
        NARROW,
    ),
    sized(
        "401-live-voice-muted-narrow-dark",
        MESSAGES,
        true,
        Pose::Voice(crate::voice::Phase::Muted),
        NARROW,
    ),
    shot("54-composer-typed-idle-light", MESSAGES, false, Pose::Typed),
    shot("55-composer-typed-idle-dark", MESSAGES, true, Pose::Typed),
    shot("56-closed-session-light", CLOSED, false, Pose::Plain),
    shot("57-closed-session-dark", CLOSED, true, Pose::Plain),
    shot(
        "58-question-first-light",
        ASKING,
        false,
        Pose::QuestionFirst,
    ),
    shot(
        "59-question-second-light",
        ASKING,
        false,
        Pose::QuestionSecond,
    ),
    shot(
        "60-question-second-dark",
        ASKING,
        true,
        Pose::QuestionSecond,
    ),
    shot("61-question-card-feed-dark", ASKING, true, Pose::Plain),
    shot("62-prompt-page-light", PROMPTED, false, Pose::PromptPage),
    shot("63-prompt-page-dark", PROMPTED, true, Pose::PromptPage),
    shot("64-details-idle-light", DETAILED, false, Pose::Details),
    shot("65-details-idle-dark", DETAILED, true, Pose::Details),
    shot("66-details-running-light", RUNNING, false, Pose::Details),
    shot("67-details-closed-light", CLOSED, false, Pose::Details),
    shot("68-details-goal-light", DETAILED_GOAL, false, Pose::Details),
    shot("69-details-goal-dark", DETAILED_GOAL, true, Pose::Details),
    shot(
        "70-details-open-light",
        DETAILED_GOAL,
        false,
        Pose::DetailsOpen,
    ),
    shot(
        "71-details-open-dark",
        DETAILED_GOAL,
        true,
        Pose::DetailsOpen,
    ),
    shot(
        "76-details-calls-light",
        DETAILED,
        false,
        Pose::DetailsCalls,
    ),
    shot("72-files-tab-light", DETAILED, false, Pose::Files),
    shot("73-files-tab-dark", DETAILED, true, Pose::Files),
    shot("74-tables-light", TABLED, false, Pose::Plain),
    shot("75-tables-dark", TABLED, true, Pose::Plain),
    shot("76-palette-light", CALM, false, Pose::Palette),
    shot("77-palette-dark", CALM, true, Pose::Palette),
    shot("78-palette-typed-dark", CALM, true, Pose::PaletteTyped),
    shot("79-slash-light", CALM, false, Pose::Slash),
    shot("80-slash-typed-dark", CALM, true, Pose::SlashTyped),
    shot("81-inbox-bell-light", INBOX, false, Pose::InboxBell),
    shot("82-inbox-open-light", INBOX, false, Pose::InboxOpen),
    shot("83-inbox-open-dark", INBOX, true, Pose::InboxOpen),
    shot("84-inbox-empty-light", INBOX_EMPTY, false, Pose::InboxOpen),
    shot("85-file-normal-light", DETAILED, false, Pose::FileNormal),
    shot("86-file-normal-dark", DETAILED, true, Pose::FileNormal),
    shot(
        "87-file-insert-dirty-dark",
        DETAILED,
        true,
        Pose::FileInsert,
    ),
    shot("88-file-conflict-dark", DETAILED, true, Pose::FileConflict),
    shot("89-file-binary-dark", DETAILED, true, Pose::FileBinary),
    shot("90-chips-mixed-light", MESSAGES, false, Pose::Chips),
    shot("91-chips-mixed-dark", MESSAGES, true, Pose::Chips),
    shot(
        "92-chips-ready-typed-light",
        MESSAGES,
        false,
        Pose::ChipsReady,
    ),
    shot(
        "93-terminal-colors-dark",
        CALM,
        true,
        Pose::Terminal(Scene::Colors),
    ),
    shot(
        "94-terminal-colors-light",
        CALM,
        false,
        Pose::Terminal(Scene::Colors),
    ),
    shot(
        "95-terminal-boxes-dark",
        CALM,
        true,
        Pose::Terminal(Scene::Boxes),
    ),
    shot(
        "96-terminal-gone-dark",
        CALM,
        true,
        Pose::Terminal(Scene::Gone),
    ),
    shot(
        "97-terminal-signal-dark",
        CALM,
        true,
        Pose::Terminal(Scene::Signal),
    ),
    shot(
        "98-terminal-two-light",
        CALM,
        false,
        Pose::Terminal(Scene::Two),
    ),
    shot("110-draft-open-light", CALM, false, Pose::DraftOpen),
    shot("111-draft-open-dark", CALM, true, Pose::DraftOpen),
    shot("112-draft-insert-dirty-dark", CALM, true, Pose::DraftInsert),
    shot("113-draft-conflict-dark", CALM, true, Pose::DraftConflict),
    shot(
        "100-settings-general-light",
        CALM,
        false,
        Pose::SettingsTab(Tab::General, false),
    ),
    shot(
        "101-settings-general-dark",
        CALM,
        true,
        Pose::SettingsTab(Tab::General, false),
    ),
    shot(
        "102-settings-providers-light",
        CALM,
        false,
        Pose::SettingsTab(Tab::Providers, false),
    ),
    shot(
        "103-settings-defaults-light",
        CALM,
        false,
        Pose::SettingsTab(Tab::Defaults, false),
    ),
    shot(
        "104-settings-shortcuts-light",
        CALM,
        false,
        Pose::SettingsTab(Tab::Shortcuts, false),
    ),
    shot(
        "105-settings-recording-light",
        CALM,
        false,
        Pose::SettingsTab(Tab::Shortcuts, true),
    ),
    shot("120-plan-ready-light", PLANNING, false, Pose::PlanReady),
    shot("121-plan-ready-dark", PLANNING, true, Pose::PlanReady),
    shot("122-plan-changed-light", PLANNING, false, Pose::PlanChanged),
    shot("123-plan-changed-dark", PLANNING, true, Pose::PlanChanged),
    shot(
        "393-plan-draft-missing-light",
        PLANNING,
        false,
        Pose::PlanMissing,
    ),
    shot(
        "394-plan-draft-missing-dark",
        PLANNING,
        true,
        Pose::PlanMissing,
    ),
    shot("127-approved-light", ASK_APPROVED, false, Pose::Plain),
    shot("128-approved-dark", ASK_APPROVED, true, Pose::Plain),
    shot(
        "129-sidebar-search-focus-light",
        MESSAGES,
        false,
        Pose::SidebarSearch,
    ),
    shot(
        "124-picker-effort-focus-light",
        MESSAGES,
        false,
        Pose::PickerEffort,
    ),
    shot(
        "125-picker-model-focus-dark",
        MESSAGES,
        true,
        Pose::PickerModel,
    ),
    shot(
        "126-sidebar-search-focus-dark",
        MESSAGES,
        true,
        Pose::SidebarSearch,
    ),
    shot("160-buttons-light", CALM, false, Pose::Buttons),
    shot("161-buttons-dark", CALM, true, Pose::Buttons),
    shot("162-find-numbers-light", DETAILED, false, Pose::FileFind),
    shot("163-find-numbers-dark", DETAILED, true, Pose::FileFind),
    sized(
        "164-buttons-narrow-light",
        CALM,
        false,
        Pose::Buttons,
        (640.0, 900.0),
    ),
    sized(
        "165-buttons-narrow-dark",
        CALM,
        true,
        Pose::Buttons,
        (640.0, 900.0),
    ),
    sized(
        "170-strip-views-light",
        DETAILED,
        false,
        Pose::StripViews,
        WIDE,
    ),
    sized(
        "171-strip-views-dark",
        DETAILED,
        true,
        Pose::StripViews,
        WIDE,
    ),
    sized(
        "172-strip-overflow-light",
        DETAILED,
        false,
        Pose::StripOverflow,
        WIDE,
    ),
    sized("173-view-menu-light", DETAILED, false, Pose::ViewMenu, WIDE),
    sized("174-view-menu-dark", DETAILED, true, Pose::ViewMenu, WIDE),
    sized(
        "175-files-view-light",
        DETAILED,
        false,
        Pose::FilesView,
        WIDE,
    ),
    sized("176-files-view-dark", DETAILED, true, Pose::FilesView, WIDE),
    sized(
        "393-explorer-find-light",
        DETAILED,
        false,
        Pose::ExplorerFind,
        WIDE,
    ),
    sized(
        "394-explorer-find-dark",
        DETAILED,
        true,
        Pose::ExplorerFind,
        WIDE,
    ),
    sized(
        "177-details-view-light",
        DETAILED,
        false,
        Pose::DetailsView,
        WIDE,
    ),
    sized(
        "178-details-view-dark",
        DETAILED,
        true,
        Pose::DetailsView,
        WIDE,
    ),
    sized(
        "181-strip-collapsed-light",
        DETAILED,
        false,
        Pose::Collapsed,
        WIDE,
    ),
    sized(
        "182-strip-collapsed-dark",
        DETAILED,
        true,
        Pose::Collapsed,
        WIDE,
    ),
    sized(
        "179-strip-narrow-light",
        DETAILED,
        false,
        Pose::StripViews,
        NARROW,
    ),
    sized(
        "180-strip-narrow-dark",
        DETAILED,
        true,
        Pose::StripViews,
        NARROW,
    ),
    sized(
        "184-strip-collapsed-narrow-light",
        DETAILED,
        false,
        Pose::Collapsed,
        NARROW,
    ),
    sized("183-home-strip-light", CALM, false, Pose::HomePage, WIDE),
    shot(
        "190-settings-key-resting-light",
        CALM,
        false,
        Pose::SettingsKey(KeyShot::Resting),
    ),
    shot(
        "190-settings-key-resting-dark",
        CALM,
        true,
        Pose::SettingsKey(KeyShot::Resting),
    ),
    shot(
        "191-settings-key-focused-light",
        CALM,
        false,
        Pose::SettingsKey(KeyShot::Focused),
    ),
    shot(
        "191-settings-key-focused-dark",
        CALM,
        true,
        Pose::SettingsKey(KeyShot::Focused),
    ),
    shot(
        "192-settings-key-revealed-light",
        CALM,
        false,
        Pose::SettingsKey(KeyShot::Revealed),
    ),
    shot(
        "192-settings-key-revealed-dark",
        CALM,
        true,
        Pose::SettingsKey(KeyShot::Revealed),
    ),
    shot(
        "193-settings-key-pending-light",
        CALM,
        false,
        Pose::SettingsKey(KeyShot::Pending),
    ),
    shot(
        "193-settings-key-pending-dark",
        CALM,
        true,
        Pose::SettingsKey(KeyShot::Pending),
    ),
    shot(
        "194-settings-key-failed-light",
        CALM,
        false,
        Pose::SettingsKey(KeyShot::Failed),
    ),
    shot(
        "194-settings-key-failed-dark",
        CALM,
        true,
        Pose::SettingsKey(KeyShot::Failed),
    ),
    shot(
        "194-settings-key-saved-light",
        CALM,
        false,
        Pose::SettingsKey(KeyShot::Saved),
    ),
    shot("205-sidebar-cards-light", ROSTER, false, Pose::SidebarCards),
    shot("206-sidebar-cards-dark", ROSTER, true, Pose::SidebarCards),
    sized(
        "207-sidebar-narrow-light",
        ROSTER,
        false,
        Pose::SidebarNarrow,
        NARROW,
    ),
    sized(
        "208-sidebar-narrow-dark",
        ROSTER,
        true,
        Pose::SidebarNarrow,
        NARROW,
    ),
    sized(
        "209-composer-narrow-light",
        MESSAGES,
        false,
        Pose::Typed,
        NARROW,
    ),
    sized(
        "210-composer-narrow-dark",
        MESSAGES,
        true,
        Pose::Typed,
        NARROW,
    ),
    shot(
        "310-preview-readme-light",
        DETAILED,
        false,
        Pose::MdPreview(PreviewPose::Readme),
    ),
    shot(
        "311-preview-readme-dark",
        DETAILED,
        true,
        Pose::MdPreview(PreviewPose::Readme),
    ),
    shot(
        "312-preview-front-matter-light",
        DETAILED,
        false,
        Pose::MdPreview(PreviewPose::Plan),
    ),
    shot(
        "313-preview-editor-header-light",
        DETAILED,
        false,
        Pose::MdPreview(PreviewPose::Editor),
    ),
    shot(
        "314-preview-front-matter-dark",
        DETAILED,
        true,
        Pose::MdPreview(PreviewPose::Plan),
    ),
    sized(
        "315-preview-wide-dark",
        DETAILED,
        true,
        Pose::MdPreview(PreviewPose::Readme),
        WIDE,
    ),
    sized(
        "316-preview-code-light",
        DETAILED,
        false,
        Pose::MdPreview(PreviewPose::Code),
        NARROW,
    ),
    sized(
        "317-preview-code-dark",
        DETAILED,
        true,
        Pose::MdPreview(PreviewPose::Code),
        NARROW,
    ),
    shot(
        "290-timeline-wide-light",
        TIMED,
        false,
        Pose::Timeline(TimelinePose::Whole),
    ),
    shot(
        "291-timeline-wide-dark",
        TIMED,
        true,
        Pose::Timeline(TimelinePose::Whole),
    ),
    shot(
        "292-timeline-zoomed-light",
        TIMED,
        false,
        Pose::Timeline(TimelinePose::Zoomed),
    ),
    shot(
        "293-timeline-details-light",
        TIMED,
        false,
        Pose::Timeline(TimelinePose::Details),
    ),
    shot(
        "294-timeline-running-light",
        TIMED_RUNNING,
        false,
        Pose::Timeline(TimelinePose::Plain),
    ),
    shot(
        "295-timeline-empty-light",
        TIMED_EMPTY,
        false,
        Pose::Timeline(TimelinePose::Plain),
    ),
    sized(
        "296-timeline-narrow-light",
        TIMED,
        false,
        Pose::Timeline(TimelinePose::Whole),
        NARROW,
    ),
    sized(
        "297-timeline-narrow-dark",
        TIMED,
        true,
        Pose::Timeline(TimelinePose::Zoomed),
        NARROW,
    ),
    // Home leaves its page open; later poses must start a new world
    shot(
        "194-settings-key-saved-dark",
        CALM,
        true,
        Pose::SettingsKey(KeyShot::Saved),
    ),
    shot("140-archives-light", ARCHIVED, false, Pose::Archives),
    shot("141-archives-dark", ARCHIVED, true, Pose::Archives),
    shot(
        "142-archives-checked-light",
        ARCHIVED,
        false,
        Pose::ArchivesChecked,
    ),
    shot(
        "143-archives-delete-light",
        ARCHIVED,
        false,
        Pose::ArchivesDelete,
    ),
    shot(
        "250-memory-light",
        MEMORY,
        false,
        Pose::Memory(MemoryScene::List),
    ),
    shot(
        "251-memory-dark",
        MEMORY,
        true,
        Pose::Memory(MemoryScene::List),
    ),
    shot(
        "252-memory-actions-light",
        MEMORY,
        false,
        Pose::Memory(MemoryScene::Actions),
    ),
    shot(
        "253-memory-edit-light",
        MEMORY,
        false,
        Pose::Memory(MemoryScene::Edit),
    ),
    shot(
        "254-memory-forgot-light",
        MEMORY,
        false,
        Pose::Memory(MemoryScene::Forgot),
    ),
    shot(
        "255-memory-move-dark",
        MEMORY,
        true,
        Pose::Memory(MemoryScene::Move),
    ),
    shot(
        "256-memory-empty-light",
        MEMORY_EMPTY,
        false,
        Pose::Memory(MemoryScene::List),
    ),
    shot("257-machine-light", MEMORY, false, Pose::Machine),
    shot("258-machine-dark", MEMORY, true, Pose::Machine),
    shot("275-project-light", MEMORY, false, Pose::Project),
    shot("276-project-dark", MEMORY, true, Pose::Project),
    shot(
        "235-settings-providers-dark",
        CALM,
        true,
        Pose::SettingsTab(Tab::Providers, false),
    ),
    shot(
        "237-settings-defaults-dark",
        CALM,
        true,
        Pose::SettingsTab(Tab::Defaults, false),
    ),
    shot(
        "238-settings-shortcuts-dark",
        CALM,
        true,
        Pose::SettingsTab(Tab::Shortcuts, false),
    ),
    shot(
        "241-archives-delete-dark",
        ARCHIVED,
        true,
        Pose::ArchivesDelete,
    ),
    shot(
        "242-archives-checked-dark",
        ARCHIVED,
        true,
        Pose::ArchivesChecked,
    ),
    // a sized pose leaves the window at its size: the narrow ones last
    sized(
        "236-settings-providers-narrow-light",
        CALM,
        false,
        Pose::SettingsTab(Tab::Providers, false),
        NARROW,
    ),
    sized(
        "239-settings-general-narrow-light",
        CALM,
        false,
        Pose::SettingsTab(Tab::General, false),
        NARROW,
    ),
    sized(
        "240-archives-narrow-light",
        ARCHIVED,
        false,
        Pose::Archives,
        NARROW,
    ),
    shot("265-find-bar-light", MESSAGES, false, Pose::FindStep),
    shot("266-find-bar-dark", MESSAGES, true, Pose::FindStep),
    sized(
        "267-find-bar-narrow-light",
        MESSAGES,
        false,
        Pose::FindStep,
        NARROW,
    ),
    sized(
        "268-find-bar-narrow-dark",
        MESSAGES,
        true,
        Pose::FindStep,
        NARROW,
    ),
    shot("325-feed-turns-light", FEED_TURNS, false, Pose::Top),
    shot("326-feed-turns-dark", FEED_TURNS, true, Pose::Top),
    shot("327-feed-answers-light", FEED_ANSWERS, false, Pose::Top),
    shot("328-feed-streaming-dark", FEED_ANSWERS, true, Pose::Plain),
    shot("329-feed-tools-light", FEED_TOOLS, false, Pose::Top),
    shot("330-feed-tools-dark", FEED_TOOLS, true, Pose::Top),
    shot("331-feed-shell-light", FEED_SHELL, false, Pose::Top),
    shot("332-feed-shell-dark", FEED_SHELL, true, Pose::Top),
    shot("333-feed-groups-light", FEED_GROUPS, false, Pose::Top),
    shot("334-feed-groups-dark", FEED_GROUPS, true, Pose::Top),
    sized(
        "335-feed-groups-narrow-light",
        FEED_GROUPS,
        false,
        Pose::Top,
        NARROW,
    ),
    sized(
        "336-feed-groups-narrow-dark",
        FEED_GROUPS,
        true,
        Pose::Top,
        NARROW,
    ),
    sized(
        "cp3-activity-open-light",
        FEED_GROUPS,
        false,
        Pose::ActivityGroupOpen,
        NARROW,
    ),
    sized(
        "cp3-activity-open-dark",
        FEED_GROUPS,
        true,
        Pose::ActivityGroupOpen,
        NARROW,
    ),
    sized(
        "337-feed-shell-narrow-light",
        FEED_SHELL,
        false,
        Pose::Top,
        NARROW,
    ),
    sized(
        "338-feed-shell-narrow-dark",
        FEED_SHELL,
        true,
        Pose::Top,
        NARROW,
    ),
    sized(
        "339-feed-credentials-light",
        FEED_CREDENTIALS,
        false,
        Pose::Top,
        NARROW,
    ),
    sized(
        "340-feed-credentials-dark",
        FEED_CREDENTIALS,
        true,
        Pose::Top,
        NARROW,
    ),
    sized(
        "371-footer-running-light",
        RUNNING,
        false,
        Pose::Footer,
        NARROW,
    ),
    sized(
        "372-footer-running-dark",
        RUNNING,
        true,
        Pose::Footer,
        NARROW,
    ),
    sized(
        "373-footer-idle-light",
        MESSAGES,
        false,
        Pose::Footer,
        NARROW,
    ),
    sized("374-footer-idle-dark", MESSAGES, true, Pose::Footer, NARROW),
    sized(
        "375-key-prompt-footer-light",
        FEED_CREDENTIALS,
        false,
        Pose::Credentials(false),
        NARROW,
    ),
    sized(
        "376-key-prompt-footer-dark",
        FEED_CREDENTIALS,
        true,
        Pose::Credentials(false),
        NARROW,
    ),
    sized(
        "377-key-compact-footer-light",
        FEED_CREDENTIALS,
        false,
        Pose::Credentials(true),
        NARROW,
    ),
    sized(
        "378-key-compact-footer-dark",
        FEED_CREDENTIALS,
        true,
        Pose::Credentials(true),
        NARROW,
    ),
    sized(
        "351-preview-refused-narrow-light",
        DETAILED,
        false,
        Pose::MdPreview(PreviewPose::Refused),
        NARROW,
    ),
    sized(
        "352-preview-source-fallback-narrow-dark",
        DETAILED,
        true,
        Pose::MdPreview(PreviewPose::SourceFallback),
        NARROW,
    ),
    sized(
        "305-home-picker-failed-light",
        CALM,
        false,
        Pose::Home(HomeScene::PickerFailed),
        WIDE,
    ),
    sized(
        "306-home-picker-failed-dark",
        CALM,
        true,
        Pose::Home(HomeScene::PickerFailed),
        WIDE,
    ),
    shot("361-machine-refresh-light", MEMORY, false, Pose::Machine),
    shot("362-machine-refresh-dark", MEMORY, true, Pose::Machine),
    shot(
        "363-machine-refreshing-light",
        World {
            staged: Staging::MachineRefresh(false),
            ..MEMORY
        },
        false,
        Pose::MachineRefresh(false),
    ),
    sized(
        "364-machine-refresh-error-narrow-dark",
        World {
            staged: Staging::MachineRefresh(true),
            ..MEMORY
        },
        true,
        Pose::MachineRefresh(true),
        NARROW,
    ),
    shot(
        "365-machine-memory-rebound-light",
        MEMORY,
        false,
        Pose::MachineMemory(MemoryScene::Rebound),
    ),
    sized(
        "366-machine-memory-orphaned-narrow-dark",
        MEMORY_EMPTY,
        true,
        Pose::MachineMemory(MemoryScene::Orphaned),
        NARROW,
    ),
    shot(
        "367-machine-memory-previous-undo-light",
        MEMORY_EMPTY,
        false,
        Pose::MachineMemory(MemoryScene::PreviousUndo),
    ),
    sized(
        "368-machine-memory-unverified-narrow-light",
        MEMORY_EMPTY,
        false,
        Pose::MachineMemory(MemoryScene::Unverified),
        NARROW,
    ),
    sized(
        "369-machine-memory-undo-unverified-narrow-dark",
        MEMORY,
        true,
        Pose::MachineMemory(MemoryScene::UndoUnverified),
        NARROW,
    ),
    shot(
        "341-timeline-dense-overview-light",
        TIMED_DENSE,
        false,
        Pose::Timeline(TimelinePose::Dense),
    ),
    shot(
        "342-timeline-dense-overview-dark",
        TIMED_DENSE,
        true,
        Pose::Timeline(TimelinePose::Dense),
    ),
    shot(
        "343-timeline-dense-zoom-light",
        TIMED_DENSE,
        false,
        Pose::Timeline(TimelinePose::DenseZoom),
    ),
    sized(
        "379-feed-approvals-light",
        FEED_APPROVALS,
        false,
        Pose::FeedApprovals,
        (640.0, 1000.0),
    ),
    sized(
        "380-feed-approvals-dark",
        FEED_APPROVALS,
        true,
        Pose::FeedApprovals,
        (640.0, 1000.0),
    ),
    sized(
        "381-feed-questions-light",
        FEED_QUESTIONS,
        false,
        Pose::FeedQuestions,
        (640.0, 1000.0),
    ),
    sized(
        "382-feed-questions-dark",
        FEED_QUESTIONS,
        true,
        Pose::FeedQuestions,
        (640.0, 1000.0),
    ),
    sized("383-feed-mcp-light", FEED_MCP, false, Pose::FeedMcp, NARROW),
    sized("384-feed-mcp-dark", FEED_MCP, true, Pose::FeedMcp, NARROW),
    sized(
        "396-recall-preview-light",
        FEED_RECALLS,
        false,
        Pose::Top,
        NARROW,
    ),
    sized(
        "397-recall-preview-dark",
        FEED_RECALLS,
        true,
        Pose::Top,
        NARROW,
    ),
    sized(
        "398-recall-expanded-light",
        FEED_RECALLS,
        false,
        Pose::RecallExpanded,
        NARROW,
    ),
    sized(
        "399-recall-expanded-dark",
        FEED_RECALLS,
        true,
        Pose::RecallExpanded,
        NARROW,
    ),
    sized(
        "353-preview-expanded-light",
        DETAILED,
        false,
        Pose::ExpandedPreview,
        NARROW,
    ),
    sized(
        "354-preview-expanded-dark",
        DETAILED,
        true,
        Pose::ExpandedPreview,
        NARROW,
    ),
    sized(
        "385-missing-details-light",
        MISSING,
        false,
        Pose::MissingDetails,
        NARROW,
    ),
    sized(
        "386-missing-details-dark",
        MISSING,
        true,
        Pose::MissingDetails,
        NARROW,
    ),
    sized(
        "387-recovery-ready-light",
        RECOVERY,
        false,
        Pose::Recovery(false),
        WIDE,
    ),
    sized(
        "388-recovery-ready-dark",
        RECOVERY,
        true,
        Pose::Recovery(false),
        WIDE,
    ),
    sized(
        "389-recovery-unknown-light",
        RECOVERY,
        false,
        Pose::Recovery(true),
        NARROW,
    ),
    sized(
        "390-recovery-unknown-dark",
        RECOVERY,
        true,
        Pose::Recovery(true),
        NARROW,
    ),
    sized(
        "391-details-title-edit-dark",
        DETAILED,
        true,
        Pose::DetailsTitleEdit(None),
        NARROW,
    ),
    sized(
        "392-details-title-error-light",
        DETAILED,
        false,
        Pose::DetailsTitleEdit(Some(
            "Could not save: the connection was lost. Try again when the server reconnects.",
        )),
        NARROW,
    ),
    sized(
        "395-plan-draft-missing-narrow-dark",
        PLANNING,
        true,
        Pose::PlanMissing,
        NARROW,
    ),
    sized(
        "420-home-lab-prefixes-dark",
        CALM,
        true,
        Pose::HomeLab(0),
        (1200.0, 820.0),
    ),
    sized(
        "421-home-lab-typing-dark",
        CALM,
        true,
        Pose::HomeLab(1),
        (1200.0, 820.0),
    ),
    sized(
        "422-home-lab-pull-request-dark",
        CALM,
        true,
        Pose::HomeLab(2),
        (1200.0, 820.0),
    ),
    sized(
        "423-home-lab-git-ssh-dark",
        CALM,
        true,
        Pose::HomeLab(3),
        (1200.0, 820.0),
    ),
    sized(
        "424-home-lab-jira-dark",
        CALM,
        true,
        Pose::HomeLab(4),
        (1200.0, 820.0),
    ),
    sized(
        "425-home-lab-mistake-dark",
        CALM,
        true,
        Pose::HomeLab(5),
        (1200.0, 820.0),
    ),
    sized(
        "426-home-lab-attached-dark",
        CALM,
        true,
        Pose::HomeLab(6),
        (1200.0, 820.0),
    ),
    sized(
        "427-home-lab-sentence-dark",
        CALM,
        true,
        Pose::HomeLab(7),
        (1200.0, 820.0),
    ),
    sized(
        "428-home-lab-not-understood-dark",
        CALM,
        true,
        Pose::HomeLab(8),
        (1200.0, 820.0),
    ),
    sized(
        "429-home-lab-editing-dark",
        CALM,
        true,
        Pose::HomeLab(9),
        (1200.0, 820.0),
    ),
    sized(
        "432-home-lab-prefixes-light",
        CALM,
        false,
        Pose::HomeLab(0),
        (1200.0, 820.0),
    ),
    sized(
        "431-home-lab-sentence-light",
        CALM,
        false,
        Pose::HomeLab(7),
        (1200.0, 820.0),
    ),
    sized(
        "430-home-lab-pull-request-light",
        CALM,
        false,
        Pose::HomeLab(2),
        (1200.0, 820.0),
    ),
    sized(
        "190-home-pills-light",
        CALM,
        false,
        Pose::Home(HomeScene::Pills),
        WIDE,
    ),
    sized(
        "191-home-pills-dark",
        CALM,
        true,
        Pose::Home(HomeScene::Pills),
        WIDE,
    ),
    sized(
        "192-home-typing-dark",
        CALM,
        true,
        Pose::Home(HomeScene::Typing),
        WIDE,
    ),
    sized(
        "193-home-broken-light",
        CALM,
        false,
        Pose::Home(HomeScene::Broken),
        WIDE,
    ),
    sized(
        "195-home-empty-light",
        CALM,
        false,
        Pose::Home(HomeScene::Empty),
        WIDE,
    ),
    sized(
        "196-home-empty-dark",
        CALM,
        true,
        Pose::Home(HomeScene::Empty),
        WIDE,
    ),
    sized(
        "197-home-picker-light",
        CALM,
        false,
        Pose::Home(HomeScene::Picker),
        WIDE,
    ),
    sized(
        "198-home-picker-dark",
        CALM,
        true,
        Pose::Home(HomeScene::Picker),
        WIDE,
    ),
    sized(
        "199-home-chips-light",
        CALM,
        false,
        Pose::Home(HomeScene::Chips),
        WIDE,
    ),
    sized(
        "200-home-chips-dark",
        CALM,
        true,
        Pose::Home(HomeScene::Chips),
        WIDE,
    ),
    sized(
        "201-home-picker-narrow-light",
        CALM,
        false,
        Pose::Home(HomeScene::Picker),
        NARROW,
    ),
    sized(
        "202-home-preparing-light",
        CALM,
        false,
        Pose::Home(HomeScene::Preparing),
        WIDE,
    ),
    sized(
        "203-home-failed-dark",
        CALM,
        true,
        Pose::Home(HomeScene::Failed),
        WIDE,
    ),
    sized(
        "204-home-controls-narrow-light",
        CALM,
        false,
        Pose::Home(HomeScene::Empty),
        NARROW,
    ),
];

/// The catalog Home's poses show.
const HOME_PROJECTS: [(&str, &str); 3] = [
    ("p-research", "Research"),
    ("p-site", "Website"),
    ("p-release", "Release train"),
];

/// The windows of the strip's poses: the showcase's default, and narrow.
const WIDE: (f32, f32) = (1440.0, 900.0);
const NARROW: (f32, f32) = (640.0, 800.0);

/// The unsubmitted title in both title editor poses.
const DETAILS_TITLE_DRAFT: &str = "Verify the delivery checklist";

/// The message the draft poses edit.
const DRAFT_TEXT: &str = "Please make the greeting read the name from an argument first,\nand fall back to standard input when none is given.\n\nShow me the diff before you run the tests.";

/// The file the find pose opens: numbers and a constant that hold the
/// query.
const FIND_TEXT: &str = "const LIMIT_40: u32 = 4096;\n\nfn main() {\n    let first = 400;\n    let total = LIMIT_40 + first;\n    println!(\"{total} {}\", 1400);\n}\n";

/// The file the poses open.
const FILE_TEXT: &str = "use std::io;\n\n/// Reads a name and greets it.\nfn main() -> io::Result<()> {\n    let mut name = String::new();\n    io::stdin().read_line(&mut name)?;\n    let greeting = format!(\"hello, {}\", name.trim());\n    println!(\"{greeting}\");\n    Ok(())\n}\n";

#[derive(Default)]
struct Samples {
    cpu: Vec<u64>,
    gpu: Vec<u64>,
    allocs: Vec<u64>,
    placeholders: Vec<u64>,
    missed: u32,
    frames: u32,
}

impl Samples {
    fn new() -> Samples {
        let room = 4096;
        Samples {
            cpu: Vec::with_capacity(room),
            gpu: Vec::with_capacity(room),
            allocs: Vec::with_capacity(room),
            placeholders: Vec::with_capacity(room),
            missed: 0,
            frames: 0,
        }
    }
}

enum Stage {
    /// Start the world of shot `n`.
    ShotWorld(usize),
    /// Wait for the shot's world, pose it, capture it.
    Shot {
        n: usize,
        ready: u32,
        /// Frames since the pose was applied; `None` before.
        posed: Option<u32>,
    },
    /// Start the world of phase `n`.
    PhaseWorld(usize),
    /// Wait for the world to settle.
    Settle {
        n: usize,
        ready: u32,
        since: Time,
    },
    /// The phase runs.
    Phase,
    Done,
}

/// The scripted run.
struct Auto {
    shots: Option<PathBuf>,
    stage: Stage,
    index: usize,
    started: Time,
    last: Time,
    wall: Instant,
    first_frame: Option<Duration>,
    samples: Samples,
    frames0: u64,
    events0: u64,
    lag_max: Duration,
    switches: u32,
    /// A terminal pose told its shell what to run.
    typed: bool,
    /// The frame of a key pose's second step, once taken.
    late: Option<u32>,
    report: Vec<String>,
    failures: Vec<String>,
    display: u64,
    /// `EV_DESK_LAYOUT=DIR`: a JSON dump of each pose's laid-out tree.
    layout: Option<PathBuf>,
    /// `EV_DESK_GUIDES=...`: layout guides painted over each pose.
    guides: Option<Guides>,
}

impl Auto {
    fn new(shots: Option<PathBuf>) -> Auto {
        Auto {
            layout: std::env::var_os("EV_DESK_LAYOUT").map(PathBuf::from),
            guides: std::env::var("EV_DESK_GUIDES")
                .ok()
                .and_then(|list| Guides::parse(&list)),
            shots,
            stage: Stage::ShotWorld(0),
            index: 0,
            started: Time::default(),
            last: Time::default(),
            wall: Instant::now(),
            first_frame: None,
            samples: Samples::new(),
            frames0: 0,
            events0: 0,
            lag_max: Duration::ZERO,
            switches: 0,
            typed: false,
            late: None,
            report: Vec::new(),
            failures: Vec::new(),
            display: 0,
        }
    }

    /// The find pose's second step: once the scan is done, goes to the
    /// second of the first two matches that share a row. Returns whether
    /// it was taken.
    fn find_step(desk: &mut Desk, ui: &mut Ui) -> bool {
        let Some(feed) = desk.feed() else {
            return false;
        };
        if feed.found().is_none() {
            return false;
        }
        let Some(search) = feed.search() else {
            return false;
        };
        let set = std::sync::Arc::clone(search.set());
        let len = set.len();
        let Some(target) = (1..len).find(
            |&at| matches!((set.get(at - 1), set.get(at)), (Some(a), Some(b)) if a.row == b.row),
        ) else {
            return true;
        };
        let from = search.current().unwrap_or(len - 1);
        for _ in 0..(target + len - from) % len {
            feed.search_step(true, ui);
        }
        true
    }

    /// Replaces the window's world.
    fn start(desk: &mut Desk, world: &World) {
        desk.reset_expansion_pose();
        let (source, firehose, keys) = world.build();
        desk.restart(source, firehose, &keys);
        // a page a pose left open would cover the feed the next pose waits
        // for
        desk.close_start();
        desk.close_machine_page();
        desk.close_project_page();
        if world.staged == Staging::Roster {
            // the record of what was seen began before the sessions did
            if let Ok(since) = chrono::DateTime::parse_from_rfc3339("2023-01-01T00:00:00Z") {
                desk.set_seen_record(crate::record::Seen::new(since));
            }
        }
    }

    /// The feed and the sidebar have their rows prepared, and the active
    /// session is caught up with its source.
    fn ready(desk: &mut Desk, pose: Option<Pose>) -> bool {
        if matches!(pose, Some(Pose::Recovery(_))) {
            return recovery::world_ready(desk);
        }
        if matches!(pose, Some(Pose::MissingDetails)) {
            return missing::world_ready(desk);
        }
        // the notification stream has delivered its first snapshot
        if matches!(pose, Some(Pose::InboxOpen | Pose::InboxBell)) && !desk.inbox_ready() {
            return false;
        }
        let sidebar_ok = !desk.sidebar_open()
            || desk.sidebar().view().layout().is_some_and(|l| {
                !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty()
            });
        if matches!(
            pose,
            Some(Pose::Archives | Pose::ArchivesChecked | Pose::ArchivesDelete)
        ) {
            // the pose opens the page: the world is ready when it lists
            // sessions the page can show
            return sidebar_ok && desk.sidebar().snapshot().total > 0;
        }
        if desk.settings_open() || desk.tabs().is_empty() {
            return sidebar_ok;
        }
        let Some(feed) = desk.feed() else {
            return sidebar_ok;
        };
        let live = matches!(feed.snapshot().status, Status::Live);
        if matches!(pose, Some(Pose::Timeline(_))) {
            // the pose covers the feed, and an empty session has no row
            return sidebar_ok && live;
        }
        let snap = feed.snapshot();
        let asked = match pose {
            Some(Pose::Approval) => snap.approval.is_some(),
            Some(Pose::FeedMcp) => snap.approval.as_ref().is_some_and(|a| a.id == "mcp-search"),
            Some(Pose::FeedApprovals) => snap.approval.as_ref().is_some_and(|a| a.id == "pending"),
            Some(Pose::FeedQuestions) => {
                snap.question.is_none()
                    && snap
                        .rows
                        .iter()
                        .filter(|r| matches!(&*r.body, RowBody::Question(_)))
                        .count()
                        == 4
            }
            Some(Pose::Question | Pose::QuestionFirst | Pose::QuestionSecond) => {
                snap.question.is_some()
            }
            Some(Pose::Waiting) => !snap.pending.is_empty(),
            Some(Pose::PromptPage) => snap
                .rows
                .iter()
                .any(|r| matches!(&*r.body, RowBody::Turn(_))),
            // the control frame reached the composer
            Some(Pose::Takeover) => feed.composer.other_controller().is_some(),
            _ => true,
        };
        let view = feed
            .view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty());
        sidebar_ok && live && asked && view && desk.pictures_pending() == 0
    }

    fn events(desk: &Desk) -> u64 {
        desk.tabs()
            .iter()
            .map(|t| t.data.slot().load().events)
            .sum()
    }

    fn lag(desk: &Desk) -> Duration {
        desk.tabs()
            .iter()
            .map(|t| t.data.slot().load().lag)
            .max()
            .unwrap_or_default()
    }

    fn record(&mut self, desk: &mut Desk, sample: &FrameSample) {
        let s = &mut self.samples;
        s.frames += 1;
        s.cpu.push(sample.cpu);
        if let Some(gpu) = sample.gpu {
            s.gpu.push(gpu);
        }
        s.allocs.push(sample.allocs);
        let placeholders = desk
            .feed()
            .and_then(|f| f.view().layout().map(|l| l.placeholders))
            .unwrap_or(0);
        s.placeholders.push(u64::from(placeholders));
        // the first two frames of a phase follow a change of rhythm
        let continuous = !matches!(PHASES[self.index].kind, Kind::Idle | Kind::IdleHidden);
        if s.frames > 2 && continuous && sample.interval > self.display * 3 / 2 {
            s.missed += 1;
        }
        self.lag_max = self.lag_max.max(Self::lag(desk));
    }

    fn begin_phase(&mut self, desk: &mut Desk, ui: &mut Ui) {
        let def = &PHASES[self.index];
        self.samples = Samples::new();
        self.started = ui.frame_time().now;
        self.last = self.started;
        self.frames0 = ui.stats().frames;
        self.events0 = Self::events(desk);
        self.lag_max = Duration::ZERO;
        self.switches = 0;
        self.wall = Instant::now();
        self.first_frame = None;
        match def.kind {
            Kind::Steady | Kind::Mixed => {
                if let Some(feed) = desk.feed() {
                    feed.jump_to_latest(ui);
                }
            }
            Kind::Sidebar => desk.sidebar().view().surface_mut().scroll_to_top(),
            Kind::Idle | Kind::IdleHidden | Kind::Scroll(_) | Kind::Tabs | Kind::Open => {}
        }
        self.drive(desk, ui, Duration::ZERO, 0.0);
    }

    fn end_phase(&mut self, desk: &mut Desk, ui: &Ui) {
        let def = &PHASES[self.index];
        let seconds = ui.frame_time().now.since(self.started).as_secs_f64();
        let folded = Self::events(desk).saturating_sub(self.events0) as f64 / seconds.max(0.001);
        let hub = format!(
            "hub events/s {folded:.0}  publish lag max {:.1} ms",
            self.lag_max.as_secs_f64() * 1e3
        );
        if matches!(def.kind, Kind::Idle | Kind::IdleHidden) {
            // the frame that ends the phase is the timer's own
            let drawn = ui.stats().frames.saturating_sub(self.frames0 + 1);
            self.report
                .push(format!("{:<42} frames drawn {drawn}  {hub}", def.name));
            if drawn != 0 {
                self.failures
                    .push(format!("{} drew {drawn} frames", def.name));
            }
            return;
        }
        let s = &mut self.samples;
        let first = self
            .first_frame
            .map(|d| format!("  first frame {:.0} ms", d.as_secs_f64() * 1e3))
            .unwrap_or_default();
        let line = format!(
            "{:<42} frames {:>4}  missed {:>3}  cpu us p50/p95/p99/max {}  allocs p50/max {}/{}  gpu us p50 {}  placeholders mean/max {}  {hub}{first}",
            def.name,
            s.frames,
            s.missed,
            percentiles(&mut s.cpu, 1000.0),
            percentile(&mut s.allocs, 50),
            percentile(&mut s.allocs, 100),
            percentile(&mut s.gpu, 50) / 1000,
            mean_max(&s.placeholders),
        );
        self.report.push(line);
    }

    fn finish(&mut self) -> ! {
        println!("ev-view showcase --auto report");
        println!("input-to-present: n/a (scripted phases send no input events)");
        println!(
            "display refresh {:.2} ms; one world (firehose and hub) per phase",
            self.display as f64 / 1e6
        );
        for line in &self.report {
            println!("{line}");
        }
        for failure in &self.failures {
            println!("FAIL: {failure}");
        }
        std::process::exit(i32::from(!self.failures.is_empty()));
    }

    fn drive(&mut self, desk: &mut Desk, ui: &mut Ui, elapsed: Duration, dt: f64) {
        let def = &PHASES[self.index];
        match def.kind {
            Kind::Idle | Kind::IdleHidden => {
                ui.request_frame_at(self.started + Duration::from_secs_f64(def.seconds));
            }
            Kind::Steady => ui.request_frame(),
            Kind::Scroll(speed) => {
                if let Some(feed) = desk.feed() {
                    #[allow(clippy::cast_possible_truncation)]
                    feed.view()
                        .surface_mut()
                        .scroll_by(-(f64::from(speed) * dt) as f32);
                }
                ui.request_frame();
            }
            Kind::Tabs => {
                #[allow(clippy::cast_possible_truncation)]
                let due = (elapsed.as_millis() / 250) as u32;
                if due > self.switches {
                    self.switches = due;
                    let next = (desk.tabs().active().unwrap_or(0) + 1) % desk.tabs().len().max(1);
                    desk.activate_tab(next);
                }
                ui.request_frame();
            }
            Kind::Sidebar => {
                #[allow(clippy::cast_possible_truncation)]
                desk.sidebar()
                    .view()
                    .surface_mut()
                    .scroll_by((3000.0 * dt) as f32);
                ui.request_frame();
            }
            Kind::Open => {
                if self.first_frame.is_none()
                    && desk
                        .feed()
                        .and_then(|f| f.view().layout().map(|l| !l.rows_in_view.is_empty()))
                        .unwrap_or(false)
                {
                    self.first_frame = Some(self.wall.elapsed());
                }
                ui.request_frame();
            }
            Kind::Mixed => {
                #[allow(clippy::cast_possible_truncation)]
                desk.sidebar()
                    .view()
                    .surface_mut()
                    .scroll_by((1500.0 * dt) as f32);
                #[allow(clippy::cast_possible_truncation)]
                let due = (elapsed.as_millis() / 1000) as u32;
                if due > self.switches {
                    self.switches = due;
                    let next = (desk.tabs().active().unwrap_or(0) + 1) % desk.tabs().len().max(1);
                    desk.activate_tab(next);
                }
                ui.request_frame();
            }
        }
    }

    /// Poses the window for a screenshot.
    fn pose(desk: &mut Desk, pose: Pose) {
        match pose {
            Pose::MissingDetails => missing::pose(desk),
            Pose::Recovery(refused) => recovery::pose(desk, refused),
            Pose::Plain | Pose::Waiting | Pose::InboxBell => {}
            Pose::FeedMcp => mcp::pose(desk),
            Pose::FeedApprovals => waits::pose(desk, false),
            Pose::FeedQuestions => waits::pose(desk, true),
            Pose::Terminal(scene) => match scene {
                Scene::Gone => desk.attach_terminal("0123456789abcdef0123456789abcdef"),
                Scene::Two => {
                    desk.open_terminal();
                    desk.new_terminal();
                }
                _ => desk.open_terminal(),
            },
            Pose::PlanReady => desk.stage_plan(Some("v1")),
            Pose::PlanChanged => desk.stage_plan(Some("v2")),
            Pose::PlanMissing => desk.stage_plan(None),
            Pose::StripViews => {
                desk.clear_views();
                desk.show_files(&["crates", "app"]);
                desk.show_details();
                desk.stage_file(
                    "crates/app/main.rs",
                    FILE_TEXT,
                    crate::file_tabs::Staged::Normal,
                );
                // the conversation shows over its views
                desk.activate_tab(0);
            }
            Pose::StripOverflow => {
                desk.clear_views();
                desk.show_files(&["crates", "app"]);
                desk.show_details();
                for n in 0..11 {
                    desk.open_file(&format!("crates/app/module_{n}.rs"), 0);
                }
            }
            Pose::ViewMenu => {
                desk.clear_views();
                desk.stage_view_menu(1);
            }
            Pose::ExplorerFind => explorer_find::pose(desk),
            Pose::FilesView => {
                desk.clear_views();
                desk.show_files(&["crates", "app"]);
            }
            Pose::DetailsView => {
                desk.clear_views();
                desk.show_details();
            }
            Pose::HomePage => {
                desk.clear_views();
                desk.open_home();
            }
            Pose::Collapsed => {
                desk.clear_views();
                desk.set_sidebar_open(false);
            }
            Pose::Home(scene) => {
                use crate::mention::Mention;
                desk.clear_views();
                let (taken, text) = match scene {
                    HomeScene::Empty => (Vec::new(), ""),
                    HomeScene::Picker | HomeScene::PickerFailed => {
                        (Vec::new(), "Fix the flaky upload test @re")
                    }
                    HomeScene::Chips => (
                        vec![
                            Mention::Project {
                                id: "p-research".into(),
                                name: "Research".into(),
                            },
                            Mention::Machine("beta".into()),
                        ],
                        "Fix the flaky upload test and show me the diff",
                    ),
                    HomeScene::Pills => (
                        vec![Mention::Project {
                            id: "p-research".into(),
                            name: "Research".into(),
                        }],
                        "In @cirocosta/ev find the issue that \
                         @https://acme.atlassian.net/browse/EV-212 describes and fix it the way \
                         @cirocosta/ev#4127 started ",
                    ),
                    HomeScene::Typing => {
                        (Vec::new(), "Port the glyph cache from @cirocosta/ev-fonts")
                    }
                    HomeScene::Broken => (Vec::new(), "Review @gh-pr:cirocosta/ev#tip and ship it"),
                    HomeScene::Preparing | HomeScene::Failed => (
                        vec![Mention::Project {
                            id: "p-research".into(),
                            name: "Research".into(),
                        }],
                        "Fix the flaky upload test and show me the diff",
                    ),
                };
                desk.stage_home(&HOME_PROJECTS, taken, text);
                match scene {
                    HomeScene::Preparing => desk.stage_home_prep(None),
                    HomeScene::Failed => {
                        desk.stage_home_prep(Some("Could not start the session: the disk is full"));
                    }
                    HomeScene::PickerFailed => {
                        desk.stage_catalog_failed("beta", "connection refused");
                    }
                    HomeScene::Empty
                    | HomeScene::Picker
                    | HomeScene::Chips
                    | HomeScene::Pills
                    | HomeScene::Typing
                    | HomeScene::Broken => {}
                }
            }
            Pose::Details | Pose::Memory(_) => desk.show_details(),
            Pose::Machine | Pose::MachineRefresh(_) | Pose::MachineMemory(_) => {
                desk.open_machine_page("alpha");
            }
            Pose::Project => desk.pose_project_page(
                "Atlas",
                &[ev_live::ProjectRepo {
                    repository: "github.com/acme/atlas".into(),
                    machine: "alpha".into(),
                }],
            ),
            Pose::MdPreview(pose) => desk.pose_preview(pose),
            Pose::ExpandedPreview => expanded_preview::pose(desk),
            Pose::Files => desk.show_files(&["crates", "app"]),
            Pose::FileNormal => {
                desk.show_files(&["crates", "app"]);
                desk.stage_file(
                    "crates/app/main.rs",
                    FILE_TEXT,
                    crate::file_tabs::Staged::Normal,
                );
            }
            Pose::FileInsert => {
                desk.show_files(&["crates", "app"]);
                desk.stage_file(
                    "crates/app/main.rs",
                    FILE_TEXT,
                    crate::file_tabs::Staged::Insert,
                );
            }
            Pose::FileFind => {
                desk.show_files(&["crates", "app"]);
                desk.stage_file(
                    "crates/app/main.rs",
                    FIND_TEXT,
                    crate::file_tabs::Staged::Find,
                );
            }
            Pose::FileConflict => {
                desk.show_files(&["crates", "app"]);
                desk.stage_file(
                    "crates/app/main.rs",
                    FILE_TEXT,
                    crate::file_tabs::Staged::Conflict,
                );
            }
            Pose::FileBinary => {
                desk.show_files(&["crates", "app"]);
                desk.stage_file("crates/app/logo.png", "", crate::file_tabs::Staged::Binary);
            }
            Pose::DraftOpen => {
                desk.stage_draft(DRAFT_TEXT, crate::draft_editor::Staged::Normal);
            }
            Pose::DraftInsert => {
                desk.stage_draft(DRAFT_TEXT, crate::draft_editor::Staged::Insert);
            }
            Pose::DraftConflict => {
                desk.stage_draft(DRAFT_TEXT, crate::draft_editor::Staged::Conflict);
            }
            Pose::Palette => desk.toggle_palette(crate::palette::Scope::All),
            Pose::InboxOpen => desk.open_inbox(),
            Pose::PaletteTyped => {
                desk.toggle_palette(crate::palette::Scope::All);
                if let Some(palette) = desk.palette_mut() {
                    palette.query.set_text("toggle");
                    palette.filter("toggle");
                }
            }
            Pose::Slash | Pose::SlashTyped => {
                if let Some(feed) = desk.feed() {
                    let typed = matches!(pose, Pose::SlashTyped);
                    feed.composer.set_box(if typed { "/f" } else { "/" });
                    if typed {
                        feed.composer.highlight_slash(1);
                    }
                }
            }
            Pose::DetailsOpen => {
                desk.show_details();
                desk.unfold_details(&["Files", "Linked sessions", "Skills"]);
            }
            Pose::DetailsTitleEdit(error) => {
                desk.show_details();
                if let Some(key) = desk.active_key().cloned() {
                    desk.details
                        .entry(key)
                        .or_default()
                        .pose_title_edit(DETAILS_TITLE_DRAFT, error);
                }
            }
            Pose::DetailsCalls => {
                desk.show_details();
                let tool = desk.feed().and_then(|f| {
                    f.snapshot()
                        .summary
                        .tools
                        .first()
                        .map(|(name, _)| name.to_string())
                });
                let calls = tool.map(|name| format!("calls:{name}"));
                let mut titles = vec!["Linked sessions", "Tools"];
                titles.extend(calls.as_deref());
                desk.unfold_details(&titles);
            }
            Pose::PromptPage => {
                let turn = desk.feed().and_then(|f| {
                    let key = f.key().clone();
                    f.snapshot()
                        .rows
                        .iter()
                        .find(|r| matches!(&*r.body, RowBody::Turn(_)))
                        .map(|r| (key, r.id.0))
                });
                if let Some((key, id)) = turn {
                    desk.open_context(&key, id);
                }
            }
            Pose::QuestionFirst | Pose::QuestionSecond => {
                use crate::chrome::answer;
                let first = Outcome {
                    answer: answer::Out {
                        option: Some(1),
                        ..answer::Out::default()
                    },
                    ..Outcome::default()
                };
                desk.composer_outcome(&first);
                if matches!(pose, Pose::QuestionSecond) {
                    let next = Outcome {
                        answer: answer::Out {
                            step: Some(1),
                            ..answer::Out::default()
                        },
                        ..Outcome::default()
                    };
                    desk.composer_outcome(&next);
                    desk.composer_outcome(&Outcome {
                        answer: answer::Out {
                            option: Some(0),
                            ..answer::Out::default()
                        },
                        ..Outcome::default()
                    });
                }
            }
            Pose::ModelMenu | Pose::EffortMenu => {
                desk.focus_picker(if matches!(pose, Pose::ModelMenu) {
                    crate::chrome::picker::Which::Model
                } else {
                    crate::chrome::picker::Which::Effort
                });
            }
            Pose::Approval | Pose::Question => Self::show(desk, |rows| {
                // the request that waits, a few rows below the top
                (0..rows.len())
                    .rev()
                    .find(|&i| {
                        rows.get(i).is_some_and(|r| match &*r.body {
                            RowBody::Approval(a) => {
                                a.decision == ev_live::row::model::Decision::Pending
                            }
                            RowBody::Question(q) => {
                                q.state == ev_live::row::model::QuestionState::Pending
                            }
                            _ => false,
                        })
                    })
                    .map(|i| (i, i.saturating_sub(4)))
            }),
            Pose::Markdown => Self::show(desk, |rows| {
                // a code block with a list before it, when there is one
                let code = |row: &ev_live::Row| {
                    matches!(&*row.body, RowBody::Text(t)
                        if matches!(&t.kind, BlockKind::Code { first_line: 1, .. }))
                };
                let list = |row: &ev_live::Row| {
                    matches!(&*row.body, RowBody::Text(t)
                        if matches!(&t.kind, BlockKind::ListItem { .. }))
                };
                let near_list = (0..rows.len()).find(|&i| {
                    rows.get(i).is_some_and(code)
                        && (i.saturating_sub(6)..i).any(|k| rows.get(k).is_some_and(list))
                });
                near_list
                    .or_else(|| (0..rows.len()).find(|&i| rows.get(i).is_some_and(code)))
                    .map(|i| (i, i.saturating_sub(6)))
            }),
            Pose::Group => Self::show(desk, |rows| {
                // a group whose first call has output
                (0..rows.len())
                    .find(|&i| {
                        rows.get(i)
                            .is_some_and(|r| matches!(&*r.body, RowBody::Group(_)))
                    })
                    .map(|i| (i, i))
            }),
            Pose::Diff => Self::show(desk, |rows| {
                (0..rows.len())
                    .find(|&i| {
                        rows.get(i)
                            .is_some_and(|r| matches!(&*r.body, RowBody::Diff(d) if !d.more))
                    })
                    .map(|i| (i, i.saturating_sub(1)))
            }),
            Pose::ScrolledUp => {
                if let Some(feed) = desk.feed() {
                    feed.view().surface_mut().scroll_by(-1400.0);
                }
            }
            Pose::NoSidebar => desk.set_sidebar_open(false),
            Pose::Settings => desk.set_settings_open(true),
            Pose::SettingsTab(tab, recording) => desk.pose_settings(tab, recording),
            Pose::Buttons => desk.set_buttons_gallery(true),
            Pose::HomeLab(variant) => desk.set_home_lab(variant),
            Pose::SettingsKey(shot) => desk.pose_settings_key(shot),
            Pose::Archives => desk.open_archives(),
            Pose::ArchivesChecked => {
                desk.open_archives();
                desk.archive_pose(3, false);
            }
            Pose::ArchivesDelete => {
                desk.open_archives();
                desk.archive_pose(3, true);
            }
            Pose::Timeline(pose) => desk.pose_timeline(pose),
            Pose::PromptOpen => {
                // the cut row of the last prompt opens
                if let Some(feed) = desk.feed() {
                    let rows = feed.snapshot().rows.clone();
                    let cut = (0..rows.len()).rev().find(|&at| {
                        rows.get(at).is_some_and(|r| feed.clip_of(r.id.0).is_some())
                            && feed.cut_row(at) == Some(at)
                    });
                    if let Some(at) = cut {
                        feed.toggle(at);
                    }
                }
            }
            Pose::Top | Pose::ActivityGroupOpen => {
                if let Some(feed) = desk.feed() {
                    if matches!(pose, Pose::ActivityGroupOpen) {
                        let first = feed
                            .snapshot()
                            .rows
                            .iter()
                            .position(|row| matches!(&*row.body, RowBody::Group(_)))
                            .expect("activity fixture has a group");
                        feed.toggle(first);
                    }
                    feed.view().surface_mut().scroll_to_top();
                }
            }
            Pose::RecallExpanded => {
                if let Some(feed) = desk.feed() {
                    let first = feed
                        .snapshot()
                        .rows
                        .iter()
                        .position(|r| matches!(&*r.body, RowBody::Memory(_)));
                    if let Some(at) = first {
                        feed.toggle(at);
                    }
                    feed.view().surface_mut().scroll_to_top();
                }
            }
            Pose::TurnFolded => {
                if let Some(feed) = desk.feed() {
                    let first = feed
                        .snapshot()
                        .rows
                        .iter()
                        .position(|r| matches!(&*r.body, RowBody::Turn(_)));
                    if let Some(at) = first {
                        feed.toggle(at);
                    }
                    feed.view().surface_mut().scroll_to_top();
                }
            }
            Pose::FindStep => {
                desk.start_search();
                if let Some(feed) = desk.feed() {
                    if let Some(search) = feed.search() {
                        search.field.set_text("the");
                    }
                    feed.search_changed();
                }
            }
            Pose::Search => {
                desk.start_search();
                if let Some(feed) = desk.feed() {
                    if let Some(search) = feed.search() {
                        search.field.set_text("deploy");
                    }
                    feed.search_changed();
                    feed.view().surface_mut().scroll_to_top();
                }
            }
            Pose::ShellOpen | Pose::ShellOriginals => Self::open_shell(desk, pose),
            Pose::Preview(_) => {
                let item = desk.feed().and_then(|feed| {
                    let key = feed.key();
                    feed.snapshot().rows.iter().find_map(|r| match &*r.body {
                        RowBody::Attachments(a) => a
                            .items
                            .first()
                            .map(|i| (a.source.as_ref().unwrap_or(key).clone(), i.clone())),
                        _ => None,
                    })
                });
                if let Some((session, item)) = item {
                    let origin = desk
                        .command_resource()
                        .and_then(|resource| desk.resource_origin(resource));
                    desk.open_preview_in(
                        crate::preview::Preview {
                            session,
                            blob: item.blob,
                            name: item.name,
                            size: item.size,
                            width: item.width,
                            height: item.height,
                        },
                        origin,
                    );
                }
            }
            Pose::Diagram(n) | Pose::DiagramSource(n) => {
                let target = Self::visual_row(
                    desk,
                    |r| matches!(&*r.body, RowBody::Text(t) if matches!(t.kind, BlockKind::Diagram { .. })),
                    n,
                );
                if let Some(at) = target {
                    Self::show(desk, |_| Some((at, at.saturating_sub(2))));
                    if matches!(pose, Pose::DiagramSource(_))
                        && let Some(feed) = desk.feed()
                    {
                        feed.toggle_source(at);
                    }
                }
            }
            Pose::Svg => {
                let target = Self::visual_row(
                    desk,
                    |r| {
                        matches!(&*r.body, RowBody::Text(t)
                        if matches!(&t.kind, BlockKind::Code { lang, .. } if &**lang == "svg"))
                    },
                    0,
                );
                if let Some(at) = target {
                    Self::show(desk, |_| Some((at, at.saturating_sub(2))));
                }
            }
            Pose::Credentials(compact) => Self::show(desk, |rows| {
                (0..rows.len())
                    .filter(|&at| {
                        rows.get(at)
                            .is_some_and(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
                    })
                    .nth(usize::from(compact))
                    .map(|at| (at, at.saturating_sub(1)))
            }),
            Pose::Footer => {
                desk.focus_composer();
                if let Some(feed) = desk.feed() {
                    feed.composer.set_box("Check the retry path too");
                    feed.composer.staged.model =
                        "research-model-with-an-extended-context-window".into();
                    feed.composer.staged.effort = "extended-reasoning-for-complex-problems".into();
                }
            }
            Pose::Voice(phase) => {
                let key = desk.active_key().cloned();
                desk.stage_voice(crate::voice::State {
                    key,
                    phase,
                    attempt: 1,
                    muted: phase == crate::voice::Phase::Muted,
                    ..crate::voice::State::default()
                });
                if let Some(feed) = desk.feed() {
                    feed.composer
                        .field
                        .set_text("Keep this draft while we talk.");
                }
            }
            Pose::CanvasLabel => {
                if let Some(at) = desk.tabs.active()
                    && desk.begin_canvas(at)
                    && let Some(canvas) = &mut desk.canvas
                {
                    canvas.pose_label(
                        ev_draw::geom::Point::new(420.0, 180.0),
                        "Retry keeps the input id",
                    );
                }
            }
            Pose::Typed => {
                desk.focus_composer();
                if let Some(feed) = desk.feed() {
                    feed.composer
                        .field
                        .set_text("Also check that the retry path keeps the same input id");
                }
            }
            Pose::Chips => {
                desk.focus_composer();
                desk.stage_chips(&[
                    (
                        "Screenshot 1",
                        State::Ready(staged_attachment(84_213)),
                        true,
                    ),
                    ("Screenshot 2", State::Uploading(62), true),
                    ("diagram.png", State::Preparing, false),
                    (
                        "broken.webp",
                        State::Failed("This is not an image".into()),
                        false,
                    ),
                ]);
            }
            Pose::PickerEffort => desk.focus_picker(crate::chrome::picker::Which::Effort),
            Pose::PickerModel => desk.focus_picker(crate::chrome::picker::Which::Model),
            Pose::SidebarSearch => {
                desk.filters.field.set_text("mul");
                desk.filters.focus = true;
            }
            Pose::SidebarNarrow => desk.set_sidebar_width(200.0),
            Pose::SidebarCards => {
                if let Some(key) = desk.sidebar().key_at(1) {
                    desk.open_session(&key);
                }
            }
            Pose::ChipsReady => {
                desk.focus_composer();
                desk.stage_chips(&[
                    (
                        "Screenshot 1",
                        State::Ready(staged_attachment(84_213)),
                        true,
                    ),
                    (
                        "error-dialog.png",
                        State::Ready(staged_attachment(2_300_000)),
                        true,
                    ),
                ]);
                if let Some(feed) = desk.feed() {
                    feed.composer.field.set_text("What does this dialog mean?");
                }
            }
            Pose::Takeover => {
                desk.focus_composer();
                if let Some(feed) = desk.feed() {
                    feed.composer
                        .field
                        .set_text("Take over and tell me what failed");
                }
                // the first Enter only asks
                desk.composer_outcome(&Outcome {
                    submitted: Some(false),
                    ..Outcome::default()
                });
            }
            Pose::Links => Self::follow_links(desk),
            Pose::Compact => {
                desk.set_compact(true);
                // the view goes to a group without opening it
                if let Some(feed) = desk.feed() {
                    let group = feed
                        .snapshot()
                        .rows
                        .iter()
                        .find(|r| matches!(&*r.body, RowBody::Group(_)))
                        .map(|r| r.id.0);
                    if let Some(id) = group {
                        feed.view()
                            .surface_mut()
                            .scroll_to(Anchor::Row { id, offset: 80.0 });
                    }
                }
            }
        }
    }

    /// The index of the `n`th row `pick` likes.
    fn visual_row(
        desk: &mut Desk,
        pick: impl Fn(&ev_live::Row) -> bool,
        n: usize,
    ) -> Option<usize> {
        let feed = desk.feed()?;
        let rows = feed.snapshot().rows.clone();
        (0..rows.len())
            .filter(|&i| rows.get(i).is_some_and(&pick))
            .nth(n)
    }

    /// Opens the first shell surface (a call that started a process), and
    /// for the second pose its original observations too, and puts the
    /// view on the turn.
    fn open_shell(desk: &mut Desk, pose: Pose) {
        let Some(feed) = desk.feed() else {
            return;
        };
        let rows = feed.snapshot().rows.clone();
        let call = (0..rows.len()).find(|&i| {
            rows.get(i)
                .is_some_and(|r| matches!(&*r.body, RowBody::Tool(t) if t.process.is_some()))
        });
        let Some(call) = call else {
            return;
        };
        if feed.fold_open(call) == Some(false) {
            feed.toggle(call);
        }
        if matches!(pose, Pose::ShellOriginals) {
            let head = (call..rows.len()).find(|&i| {
                rows.get(i)
                    .is_some_and(|r| matches!(&*r.body, RowBody::Originals(_)))
            });
            if let Some(head) = head {
                if feed.fold_open(head) == Some(false) {
                    feed.toggle(head);
                }
                // the second observation (the first is the call itself)
                // opens too, with its output
                let poll = (head + 1..rows.len()).find(|&i| {
                    rows.get(i).is_some_and(|r| {
                        r.fold == ev_live::Fold::Closed
                            && matches!(&*r.body, RowBody::Tool(_))
                            && r.depth > rows.get(head).map_or(0, |h| h.depth)
                    })
                });
                if let Some(poll) = poll
                    && feed.fold_open(poll) == Some(false)
                {
                    feed.toggle(poll);
                }
            }
        }
        let top = call.saturating_sub(2);
        if let Some(id) = rows.get(top).map(|r| r.id.0) {
            feed.view()
                .surface_mut()
                .scroll_to(Anchor::Row { id, offset: 8.0 });
        }
    }

    /// Follows the answer's links as a click would: the shell run it
    /// cites (the view goes to its call) and the file (the status bar
    /// says file tabs are not built).
    fn follow_links(desk: &mut Desk) {
        let found = desk.feed().and_then(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .enumerate()
                .find_map(|(at, r)| match &*r.body {
                    RowBody::Text(t) if t.spans.iter().any(|s| s.target.is_some()) => {
                        let spans = |pick: fn(&ev_live::row::model::LinkTarget) -> bool| {
                            t.spans
                                .iter()
                                .position(|s| s.target.as_deref().is_some_and(pick))
                        };
                        Some((
                            at,
                            r.id.0,
                            spans(|t| matches!(t, ev_live::row::model::LinkTarget::Shell { .. })),
                            spans(|t| matches!(t, ev_live::row::model::LinkTarget::File { .. })),
                        ))
                    }
                    _ => None,
                })
        });
        let Some((index, id, shell, file)) = found else {
            return;
        };
        for span in [shell, file].into_iter().flatten() {
            let click = ev_ui::Click {
                hit: ev_ui::surface::SurfaceHit {
                    index,
                    id,
                    present: true,
                    hit: Some(crate::feed::hit::Hit::Link(u32::try_from(span).unwrap_or(0)).id()),
                    local: ev_draw::geom::Point::default(),
                },
                double: false,
            };
            desk.feed_click(&click);
        }
    }

    /// Opens what hides the row `find` picks and puts the view at the row
    /// `find` names as the top: `find` returns (the row to show, the row
    /// to put at the top).
    fn show(
        desk: &mut Desk,
        find: impl Fn(&ev_live::Tree<ev_live::Row>) -> Option<(usize, usize)>,
    ) {
        let Some(feed) = desk.feed() else {
            return;
        };
        let rows = feed.snapshot().rows.clone();
        let Some((target, top)) = find(&rows) else {
            return;
        };
        feed.open_to(target);
        // a group shows its first call open, so its output is on screen
        if let Some(row) = rows.get(target)
            && matches!(&*row.body, RowBody::Group(_))
        {
            if row.fold == ev_live::Fold::Closed {
                feed.toggle(target);
            }
            let call = (target + 1..rows.len()).find(|&i| {
                rows.get(i).is_some_and(|r| {
                    matches!(&*r.body, RowBody::Tool(_)) && r.fold == ev_live::Fold::Closed
                })
            });
            if let Some(call) = call {
                feed.toggle(call);
            }
        }
        if let Some(id) = rows.get(top).map(|r| r.id.0) {
            feed.view()
                .surface_mut()
                .scroll_to(Anchor::Row { id, offset: 8.0 });
        }
    }
}

/// `EV_DESK_SHOTS=a,b`: take only the screenshots whose names contain one
/// of the fragments, and skip the measured phases. For looking at one
/// pose without the several minutes of the whole run.
fn only_shots() -> Option<Vec<String>> {
    let list = std::env::var("EV_DESK_SHOTS").ok()?;
    let list: Vec<String> = list
        .split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect();
    (!list.is_empty()).then_some(list)
}

fn percentile(v: &mut [u64], p: usize) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[(v.len() - 1) * p / 100]
}

#[allow(clippy::cast_precision_loss)]
fn percentiles(v: &mut [u64], unit: f64) -> String {
    let mut f = |p| percentile(v, p) as f64 / unit;
    format!("{:.0}/{:.0}/{:.0}/{:.0}", f(50), f(95), f(99), f(100))
}

#[allow(clippy::cast_precision_loss)]
fn mean_max(v: &[u64]) -> String {
    let max = v.iter().copied().max().unwrap_or(0);
    let mean = v.iter().sum::<u64>() as f64 / v.len().max(1) as f64;
    format!("{mean:.1}/{max}")
}

/// The longest a world gets to settle.
const SETTLE: Duration = Duration::from_secs(40);

impl Script for Auto {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, sample: Option<&FrameSample>) {
        let ft = *ui.frame_time();
        self.display = ft.interval;
        if let (Some(sample), Stage::Phase) = (sample, &self.stage) {
            self.record(desk, sample);
        }
        // guides belong to the poses: the measured phases never show them
        let posing = matches!(self.stage, Stage::Shot { .. });
        ui.set_guides(if posing { self.guides } else { None });
        // the lists report their rows while a pose is up
        ui.set_trace(posing && (self.layout.is_some() || self.guides.is_some()));
        match self.stage {
            Stage::ShotWorld(n) => {
                let only = only_shots();
                if only.is_some() && n >= SHOTS.len() {
                    // a filtered run takes pictures and measures nothing
                    self.finish();
                }
                if (self.shots.is_none() && self.layout.is_none()) || n >= SHOTS.len() {
                    // the sized poses are done: the measured phases run at
                    // the window's own size
                    ui.request_window_size(crate::window::SIZE.0, crate::window::SIZE.1);
                    self.stage = Stage::PhaseWorld(0);
                    return self.frame(desk, ui, None);
                }
                if only
                    .as_deref()
                    .is_some_and(|only| !only.iter().any(|f| SHOTS[n].name.contains(f.as_str())))
                {
                    self.stage = Stage::ShotWorld(n + 1);
                    return self.frame(desk, ui, None);
                }
                Self::start(desk, &SHOTS[n].world);
                self.typed = false;
                desk.set_sidebar_open(true);
                desk.set_sidebar_width(crate::theme::size::INLINE_NAVIGATION);
                // a search a pose typed would leave the next world's
                // sidebar with no row, which the pose waits for
                desk.voice = crate::voice::Voice::default();
                desk.filters.field.clear();
                // the palette a pose opened stays over the next pose,
                // and so does the view menu
                desk.close_palette();
                desk.view_menu = None;
                desk.set_settings_open(false);
                desk.set_buttons_gallery(false);
                if let Some((w, h)) = SHOTS[n].size {
                    ui.request_window_size(w, h);
                }
                ui.request_frame();
                self.started = ft.now;
                self.stage = Stage::Shot {
                    n,
                    ready: 0,
                    posed: None,
                };
            }
            Stage::Shot { n, ready, posed } => {
                let shot = &SHOTS[n];
                ui.request_frame();
                desk.set_dark(ui, shot.dark);
                let ok = Self::ready(desk, Some(shot.pose));
                let ready = if ok { ready + 1 } else { 0 };
                // the pose is applied once, when the world is ready: a
                // pose that moves the view must not be applied again
                // because the view needed a few frames to settle after it
                let posed = match posed {
                    None if ready >= 20 => {
                        Self::pose(desk, shot.pose);
                        Some(0)
                    }
                    None => None,
                    Some(frames) => Some(frames + 1),
                };
                // the pose needs a few frames to be prepared and drawn
                // pictures that load on workers get a few more frames
                // a picker's menu draws once the server's lists came
                let lists = !matches!(shot.pose, Pose::ModelMenu | Pose::EffortMenu)
                    || desk.feed().is_some_and(|f| f.composer.models.is_some());
                // a terminal pose waits for its shell, then runs its program
                let terminal = match shot.pose {
                    Pose::Terminal(scene) if posed.is_some() => {
                        let live = desk
                            .terms()
                            .shown_tab()
                            .is_some_and(|t| t.snapshot().status.is_live());
                        if live && !self.typed {
                            self.typed = true;
                            desk.terminal_text(scene.typed());
                        }
                        scene.shown(desk)
                    }
                    _ => true,
                };
                // the key poses change the page after it was read: the
                // read is done when their second step is
                let key_pose = match shot.pose {
                    Pose::SettingsKey(key) => Some(key),
                    _ => None,
                };
                if let (Some(key), Some(frames), true, None) =
                    (key_pose, posed, desk.settings_ready(), self.late)
                {
                    desk.pose_settings_key_late(key);
                    self.late = Some(frames);
                }
                // a memory pose waits for the panel's listing, then poses it
                if let (Pose::Memory(scene), Some(frames), None) = (shot.pose, posed, self.late)
                    && desk.pose_memory(scene)
                {
                    self.late = Some(frames);
                }
                // the machine page's charts fill with a dozen polls,
                // asked at once rather than every 3 seconds
                if matches!(
                    shot.pose,
                    Pose::Machine | Pose::MachineRefresh(_) | Pose::MachineMemory(_)
                ) && desk.machine_page_polls() < 12
                {
                    desk.poll_machine_page();
                }
                if let (Pose::MachineMemory(scene), Some(frames), None) =
                    (shot.pose, posed, self.late)
                    && desk.machine_page_polls() >= 12
                    && desk.pose_machine_memory(scene)
                {
                    self.late = Some(frames);
                }
                if let (Pose::MachineRefresh(_), Some(frames), None) = (shot.pose, posed, self.late)
                    && desk.memory_listed()
                    && desk.machine_page_polls() >= 12
                {
                    desk.refresh_machine_page();
                    self.late = Some(frames);
                }
                if let (Pose::Machine | Pose::Project, Some(frames), None) =
                    (shot.pose, posed, self.late)
                    && desk.memory_listed()
                    && (!matches!(shot.pose, Pose::Machine) || desk.machine_page_polls() >= 12)
                {
                    self.late = Some(frames);
                }
                // the find pose moves to its match once the scan is done
                if let (Pose::FindStep, Some(frames), None) = (shot.pose, posed, self.late)
                    && Self::find_step(desk, ui)
                {
                    self.late = Some(frames);
                }
                // align the overview once the accepted action / disclosure
                // has reached its final prepared height.
                if matches!(
                    shot.pose,
                    Pose::FeedApprovals | Pose::FeedQuestions | Pose::FeedMcp
                ) && let Some(frames) = posed
                    && self.late.is_none()
                    && if matches!(shot.pose, Pose::FeedMcp) {
                        mcp::ready(desk)
                    } else {
                        waits::ready(desk, matches!(shot.pose, Pose::FeedQuestions))
                    }
                {
                    waits::align(desk);
                    self.late = Some(frames);
                }
                if posed.is_some()
                    && matches!(shot.pose, Pose::Recovery(false))
                    && self.late.is_none()
                    && recovery::provider_ready(desk, "beta")
                {
                    recovery::finish(desk);
                    self.late = posed;
                }
                if matches!(shot.pose, Pose::Preview(true))
                    && self.late.is_none()
                    && let Some((_, picture)) = desk.preview_drawn()
                    && desk.preview_texture_ready()
                    && desk.preview_gesture(
                        &ev_host::Event::Magnify(ev_host::Magnify {
                            phase: ev_host::ScrollPhase::Began,
                            ..ev_host::Magnify::new(
                                1.0,
                                (picture.x + picture.w * 0.35, picture.y + picture.h * 0.42),
                            )
                        }),
                        ui.now(),
                    )
                {
                    self.late = posed;
                }
                let read = match shot.pose {
                    Pose::Preview(zoom) => {
                        desk.preview_texture_ready()
                            && desk.preview_drawn().is_some()
                            && (!zoom || self.late.is_some_and(|at| posed > Some(at)))
                    }
                    Pose::SettingsKey(_)
                    | Pose::Memory(_)
                    | Pose::MachineMemory(_)
                    | Pose::Machine
                    | Pose::Project
                    | Pose::FindStep => self.late.is_some_and(|at| posed >= Some(at + 8)),
                    Pose::MachineRefresh(refused) => {
                        self.late.is_some_and(|at| posed >= Some(at + 8))
                            && (!refused || !desk.machine_page_refreshing())
                    }
                    Pose::MdPreview(pose) => desk.preview_posed(pose),
                    Pose::ExpandedPreview => expanded_preview::ready(desk),
                    Pose::MissingDetails => missing::ready(desk),
                    Pose::DetailsTitleEdit(error) => desk
                        .active_key()
                        .and_then(|key| desk.details.get(key))
                        .and_then(|details| details.edit.open.as_ref())
                        .is_some_and(|edit| {
                            edit.field == crate::chrome::details::Field::Title
                                && edit.state.text() == DETAILS_TITLE_DRAFT
                                && edit.error.as_deref() == error
                                && !edit.saving
                        }),
                    Pose::Recovery(refused) => {
                        (refused || self.late.is_some()) && recovery::ready(desk, refused)
                    }
                    Pose::Timeline(_) => desk.timeline_drawn(),
                    Pose::SettingsTab(..) => desk.settings_ready(),
                    Pose::FeedMcp => {
                        self.late.is_some_and(|at| posed >= Some(at + 8)) && mcp::ready(desk)
                    }
                    Pose::FeedApprovals => {
                        self.late.is_some_and(|at| posed >= Some(at + 8))
                            && waits::ready(desk, false)
                    }
                    Pose::FeedQuestions => {
                        self.late.is_some_and(|at| posed >= Some(at + 8))
                            && waits::ready(desk, true)
                    }
                    _ => true,
                };
                let settled = posed >= Some(12)
                    && terminal
                    && lists
                    && read
                    && (desk.pictures_pending() == 0 || posed >= Some(240));
                if settled {
                    if let Pose::Recovery(refused) = shot.pose
                        && let Err(error) = recovery::check(desk, ui, refused)
                    {
                        self.failures.push(format!("{}: {error}", shot.name));
                        self.late = None;
                        self.stage = Stage::ShotWorld(n + 1);
                        return;
                    }
                    if matches!(shot.pose, Pose::MissingDetails)
                        && let Err(error) = missing::check(desk, ui)
                    {
                        self.failures.push(format!("{}: {error}", shot.name));
                        self.late = None;
                        self.stage = Stage::ShotWorld(n + 1);
                        return;
                    }
                    if matches!(
                        shot.pose,
                        Pose::FeedApprovals | Pose::FeedQuestions | Pose::FeedMcp
                    ) && let Err(error) = if matches!(shot.pose, Pose::FeedMcp) {
                        mcp::check(desk)
                    } else {
                        waits::check(desk, matches!(shot.pose, Pose::FeedQuestions))
                    } {
                        self.failures.push(format!("{}: {error}", shot.name));
                        self.late = None;
                        self.stage = Stage::ShotWorld(n + 1);
                        return;
                    }
                    if matches!(shot.pose, Pose::ExpandedPreview)
                        && let Err(error) = expanded_preview::check(desk)
                    {
                        self.failures.push(format!("{}: {error}", shot.name));
                        self.stage = Stage::ShotWorld(n + 1);
                        return;
                    }
                    if let Some(dir) = &self.layout {
                        // the frame before this one: the pose has settled
                        let path = dir.join(format!("{}.json", shot.name));
                        if let Err(error) = std::fs::write(&path, ui.layout_json()) {
                            eprintln!("ev-view: cannot write {}: {error}", path.display());
                        }
                    }
                    if self.shots.is_some() {
                        ui.capture(n as u64);
                    }
                    self.late = None;
                    self.stage = Stage::ShotWorld(n + 1);
                } else if ft.now.since(self.started) > SETTLE
                    && (posed.is_none()
                        || matches!(
                            shot.pose,
                            Pose::FeedApprovals
                                | Pose::FeedQuestions
                                | Pose::FeedMcp
                                | Pose::MissingDetails
                                | Pose::DetailsTitleEdit(_)
                                | Pose::Recovery(_)
                        ))
                {
                    self.failures.push(format!("{} never settled", shot.name));
                    self.late = None;
                    self.stage = Stage::ShotWorld(n + 1);
                } else {
                    self.stage = Stage::Shot { n, ready, posed };
                }
            }
            Stage::PhaseWorld(n) => {
                let def = &PHASES[n];
                if let Some(world) = &def.world {
                    Self::start(desk, world);
                }
                // the sample of the frame that started the world is not
                // this phase's
                let hidden = def.kind == Kind::IdleHidden;
                desk.set_sidebar_open(!hidden);
                desk.set_settings_open(hidden);
                desk.set_dark(ui, true);
                ui.request_frame();
                self.started = ft.now;
                self.stage = Stage::Settle {
                    n,
                    ready: 0,
                    since: ft.now,
                };
            }
            Stage::Settle { n, ready, since } => {
                let def = &PHASES[n];
                if def.kind == Kind::Idle && ready == 0 {
                    // the idle scene has no animation: a focused composer
                    // intentionally wakes every 500 ms to blink its caret.
                    desk.focus_feed();
                }
                // an opening is measured from the start: no settling
                let ok = def.kind == Kind::Open
                    || (def.kind == Kind::IdleHidden && ready > 30)
                    || Self::ready(desk, None);
                let ready = if ok || def.kind == Kind::IdleHidden {
                    ready + 1
                } else {
                    0
                };
                // the frames that settle the world are asked for here; the
                // frame that starts an idle phase must not ask for one
                if !(def.kind == Kind::Open || ready >= 40) {
                    ui.request_frame();
                }
                if def.kind == Kind::Open || ready >= 40 {
                    self.index = n;
                    self.stage = Stage::Phase;
                    self.begin_phase(desk, ui);
                } else if ft.now.since(since) > SETTLE {
                    self.failures.push(format!("{} never settled", def.name));
                    self.index = n;
                    self.stage = Stage::Phase;
                    self.begin_phase(desk, ui);
                } else {
                    self.stage = Stage::Settle { n, ready, since };
                }
            }
            Stage::Phase => {
                let elapsed = ft.now.since(self.started);
                let dt = ft.now.since(self.last).as_secs_f64().min(0.05);
                self.last = ft.now;
                if elapsed.as_secs_f64() >= PHASES[self.index].seconds {
                    self.end_phase(desk, ui);
                    if self.index + 1 == PHASES.len() {
                        self.stage = Stage::Done;
                        self.finish();
                    }
                    self.stage = Stage::PhaseWorld(self.index + 1);
                    return self.frame(desk, ui, None);
                }
                if matches!(PHASES[self.index].kind, Kind::Idle | Kind::IdleHidden) {
                    eprintln!(
                        "unexpected idle frame: {}: {}",
                        PHASES[self.index].name,
                        ui.stats().cause
                    );
                }
                self.drive(desk, ui, elapsed, dt);
            }
            Stage::Done => {}
        }
    }
}

/// Scratch settings for the Settings poses: a settings file with every
/// preference set and a worker, and no shortcuts file.
fn scratch_files(dir: &std::path::Path) -> crate::settings::Files {
    let settings = dir.join("home").join("settings.json");
    let seeded = std::fs::create_dir_all(dir.join("home")).and_then(|()| {
        std::fs::write(
            &settings,
            br#"{"dictation": true, "notification_sounds": false, "future": {"kept": true},
"ssh_workers": [{"name": "mini", "host": "lima-mini", "socket": "/home/ev/.local/state/ev/ev.sock"}]}"#,
        )
    });
    if let Err(error) = seeded {
        eprintln!("ev-view: cannot seed {}: {error}", settings.display());
    }
    crate::settings::Files {
        settings: Some(settings),
        shortcuts: Some(dir.join("state").join("view-shortcuts.json")),
    }
}

/// `showcase --auto`: the scripted phases and their report. Does not
/// return: the process exits when the run is over.
pub fn run(args: &Showcase) -> u8 {
    let shots = args.screenshot.as_ref().map(PathBuf::from);
    if let Some(dir) = &shots
        && let Err(error) = std::fs::create_dir_all(dir)
    {
        eprintln!("ev-view: cannot create {}: {error}", dir.display());
        return 2;
    }
    if let Some(dir) = std::env::var_os("EV_DESK_LAYOUT")
        && let Err(error) = std::fs::create_dir_all(&dir)
    {
        eprintln!("ev-view: cannot create {}: {error}", dir.to_string_lossy());
        return 2;
    }
    if std::env::var_os("EV_DESK_LAYOUT").is_some() || std::env::var_os("EV_DESK_GUIDES").is_some()
    {
        // the rows of the lists are built from now on with their shapes kept
        ev_draw::chunk::set_trace(true);
    }
    let (mut setup, _) = showcase::setup(STILL.params(), STILL.follows);
    // the Settings poses read and show files: scratch ones, in the
    // screenshots' directory, never the account's
    if let Some(dir) = &shots {
        setup.files = scratch_files(&dir.join(".settings-scratch"));
    }
    let sink = shots.clone().map(|dir| -> crate::meter::Sink {
        Box::new(move |tag, capture| {
            let name = usize::try_from(tag)
                .ok()
                .and_then(|n| SHOTS.get(n))
                .map_or("shot", |s| s.name);
            if let Err(error) = write_png(&dir.join(format!("{name}.png")), capture) {
                eprintln!("ev-view: cannot write {name}: {error}");
            }
        })
    });
    crate::window::run(setup, Some(Box::new(Auto::new(shots))), sink)
}

/// What `--auto-real` sends through the composer.
const REAL_INPUT: &str = "Say hello in one short sentence.";

/// `--auto-real`: opens the first session the server lists, waits for it
/// to be live, writes [`REAL_INPUT`] in the composer and presses Enter
/// (the window's own send path: the field, `Composer::submit`,
/// `Hub::request`, the server), waits for the message and the end of the
/// turn to show in the feed, takes a screenshot into `dir` and exits 0;
/// exits 1 when that does not happen within a minute. The keystrokes
/// cannot be scripted in a real window (the scripted host exists only
/// headless), so the text goes into the field and the submit goes through
/// the same call Enter makes; the headless tests press the keys.
pub fn run_real(setup: Setup, dir: &str) -> u8 {
    let dir = PathBuf::from(dir);
    if let Err(error) = std::fs::create_dir_all(&dir) {
        eprintln!("ev-view: cannot create {}: {error}", dir.display());
        return 2;
    }
    let sink: crate::meter::Sink = {
        let dir = dir.clone();
        Box::new(move |_, capture| {
            let path = dir.join("real.png");
            match write_png(&path, capture) {
                Ok(()) => println!("screenshot: {}", path.display()),
                Err(error) => {
                    eprintln!("ev-view: cannot write {}: {error}", path.display());
                    std::process::exit(1);
                }
            }
        })
    };
    crate::window::run(setup, Some(Box::new(Real::default())), Some(sink))
}

/// The script of `--auto-real`.
#[derive(Default)]
struct Real {
    started: Option<Time>,
    opened: bool,
    settled: u32,
    captured: bool,
    after: u32,
    /// The input was sent.
    sent: bool,
}

impl Script for Real {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, _: Option<&FrameSample>) {
        let now = ui.frame_time().now;
        let started = *self.started.get_or_insert(now);
        ui.request_frame();
        if self.captured {
            // the capture is delivered after its frame
            self.after += 1;
            if self.after > 20 {
                let line = desk
                    .feed()
                    .map(|f| {
                        let s = f.snapshot();
                        format!(
                            "session {} title {:?} status {:?} rows {} events {}",
                            f.key().id,
                            s.title,
                            s.status,
                            s.rows.len(),
                            s.events
                        )
                    })
                    .unwrap_or_default();
                println!("{line}");
                std::process::exit(0);
            }
            return;
        }
        if now.since(started) > Duration::from_secs(60) {
            let (user, end, error) = Self::arrived(desk);
            eprintln!(
                "ev-view: no live session within 60 s (message shown {user}, turn end shown {end}, composer error {error:?}, sent {}, sending {})",
                self.sent,
                desk.feed().is_some_and(|f| f.composer.sending())
            );
            std::process::exit(1);
        }
        if !self.opened {
            let key = desk.sidebar().key_at(0);
            if let Some(key) = key {
                desk.open_session(&key);
                self.opened = true;
            }
            return;
        }
        let total = desk.sidebar().snapshot().total;
        let ready = Self::live(desk);
        self.settled = if ready { self.settled + 1 } else { 0 };
        if self.settled >= 30 && !self.sent {
            println!("sessions listed: {total}");
            desk.focus_composer();
            if let Some(feed) = desk.feed() {
                feed.composer.field.set_text(REAL_INPUT);
            }
            let enter = Outcome {
                submitted: Some(false),
                ..Outcome::default()
            };
            desk.composer_outcome(&enter);
            // another client (the `ev ask` that made the session) may
            // still control it: the first Enter asks, the second takes
            // control and sends
            if desk.feed().is_some_and(|f| f.composer.confirming()) {
                println!("another client controls the session: Enter again to take control");
                desk.composer_outcome(&enter);
            }
            self.sent = true;
            self.settled = 0;
            println!("sent: {REAL_INPUT}");
        } else if self.sent && self.settled >= 30 {
            let (user, end, error) = Self::arrived(desk);
            if user && end {
                println!("the message and the end of the turn are in the feed (error: {error:?})");
                ui.capture(0);
                self.captured = true;
            }
        }
    }
}

impl Real {
    /// Whether the feed shows the message sent and the end of a turn, and
    /// the composer's error if it has one.
    fn arrived(desk: &mut Desk) -> (bool, bool, Option<String>) {
        let Some(feed) = desk.feed() else {
            return (false, false, None);
        };
        let rows = &feed.snapshot().rows;
        let user = rows.iter().any(|r| {
            matches!(&*r.body, RowBody::Text(t)
                if t.role == ev_live::row::model::Role::User && t.text.contains(REAL_INPUT))
        });
        let end = rows.iter().any(|r| matches!(&*r.body, RowBody::TurnEnd(_)));
        (user, end, feed.composer.error().map(str::to_owned))
    }

    fn live(desk: &mut Desk) -> bool {
        let Some(feed) = desk.feed() else {
            return false;
        };
        let live = matches!(feed.snapshot().status, Status::Live);
        live && feed
            .view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    }
}

/// The attachment a staged ready chip holds.
fn staged_attachment(size: u64) -> ev_protocol::Attachment {
    ev_protocol::Attachment {
        reference: "staged".into(),
        name: String::new(),
        mime: "image/png".into(),
        size,
        width: 0,
        height: 0,
    }
}
