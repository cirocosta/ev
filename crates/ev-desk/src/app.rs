//! The window's application: its state, the top-level frame, and what
//! the user's actions do. `page` declares the nodes, `sidebar` and `feed`
//! own the two surfaces, `wiring` owns the data plane's handle.
//!
//! The frame, in order: take the sample of the frame before (when
//! measuring), let the script steer, handle mail (second launches),
//! bring the shown snapshots up to date (the directory, the active tab,
//! the commands' outcomes: a generation compare each, a diff when it
//! moved), then declare. Nothing in a frame walks sessions or rows: the
//! counts come from the snapshots' fields, and the surfaces are told only
//! what changed.
//!
//! Idle (rule 5): [`App::wake`] answers whether a slot the window shows
//! changed in a way the window shows; a publish to a slot that is not on
//! screen wakes nothing, and a directory change while the sidebar is
//! hidden wakes the UI only when the totals or a machine's state moved.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ev_draw::image::ImageStore;
use ev_host::{Command, Event, Time};
use ev_live::{Config, DirectorySnap, Fate, Firehose, Hub, Requests, SessionKey, Source};
use ev_ui::surface::Anchor;
use ev_ui::{App, Capture, Context, EventCx, Id, PaintCx, Theme, Ui};

use crate::chrome::side::{self, Choice, Filters};
use crate::chrome::titlebar::{StripSpan, TabAction};
use crate::chrome::toolbar::Act;
use crate::cli::Launch;
use crate::feed::FeedTab;
use crate::history::History;
use crate::icons::{Icons, Mark};
use crate::instance::Owner;
use crate::keys::{Action, Keys};
use crate::meter::{Meter, Script, Sink};
use crate::ops::Pending;
use crate::persist::{Persist, Restored};
use crate::pictures::{Fetch, Pictures};
use crate::record::Compact;
use crate::shortcuts::Focus;
use crate::sidebar::Sidebar;
use crate::tabs::Tabs;
use crate::theme::{Palettes, Styles, height, make_theme, size};
use crate::wiring::{Inbox, Mail, Wiring};

/// The clock ages are measured by, in milliseconds since the epoch.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;
type QuitSave = (
    u64,
    std::sync::mpsc::Receiver<(u64, Result<(), crate::record::FlushError>)>,
);

/// The least time between two marks of the session on screen as seen.
const SEEN_EVERY_MS: i64 = 2_000;
/// How far ahead of the clock a mark as seen reaches.
const SEEN_AHEAD_MS: i64 = 5_000;

/// How often the ages in the sidebar are looked at.
const RETIME_EVERY: Duration = Duration::from_secs(30);

/// The system clock.
pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
    })
}

/// How the window starts.
pub struct Setup {
    /// Where sessions and the directory come from.
    pub source: Arc<dyn Source>,
    /// How the hub runs.
    pub config: Config,
    /// The key bindings.
    pub keys: Keys,
    /// The records, when this run keeps any.
    pub persist: Option<Persist>,
    /// What the records said.
    pub restored: Restored,
    /// The instance this window owns, whose second launches it handles.
    pub owner: Option<Owner>,
    /// Pin the appearance for synthetic runs; ordinary windows follow the system.
    pub forced_dark: Option<bool>,
    /// Show the frame counters in the status bar.
    pub trace: bool,
    /// The clock of ages.
    pub clock: Clock,
    /// The synthetic source, when the source is one.
    pub firehose: Option<Arc<Firehose>>,
    /// What the command line asked for.
    pub launch: Launch,
    /// Sessions to open at start, besides the restored tabs.
    pub open: Vec<SessionKey>,
    /// The image store the window draws from. `None` is the process's
    /// store, which the window's renderer is attached to; a test gives its
    /// own and attaches its own renderer.
    pub images: Option<ImageStore>,
    /// Where terminals come from. Without one a terminal tab opens as
    /// lost, with the reason.
    pub terminals: Option<Arc<dyn ev_live::TerminalSource>>,
    /// The files the Settings page reads and writes. None by default: a
    /// window keeps no settings unless its owner names the files.
    pub files: crate::settings::Files,
    /// Open an ordinary Browser alongside the first showcase session.
    #[cfg(target_os = "macos")]
    pub browser_url: Option<String>,
    /// The synthetic component page, when requested by showcase.
    pub gallery: Option<crate::chrome::gallery::Section>,
    /// This is the panel under the menu bar item.
    pub panel: bool,
    /// The process service; synthetic and automated windows leave this absent.
    pub dictation: Option<crate::dictation::Host>,
}

impl Setup {
    /// Defaults over `source`: no records, no instance, system clock.
    pub fn new(source: Arc<dyn Source>) -> Self {
        Self {
            source,
            config: Config::default(),
            keys: Keys::defaults(),
            persist: None,
            restored: Restored::empty(),
            owner: None,
            forced_dark: None,
            trace: false,
            clock: system_clock(),
            firehose: None,
            launch: Launch::Activate,
            open: Vec::new(),
            images: None,
            terminals: None,
            files: crate::settings::Files::default(),
            #[cfg(target_os = "macos")]
            browser_url: None,
            panel: false,
            gallery: None,
            dictation: None,
        }
    }
}

/// The text of the window that depends on counts, formatted when they
/// change and not before.
#[derive(Default)]
pub(crate) struct Texts {
    pub status_total: String,
    counts: u32,
}

impl Texts {
    fn update(&mut self, snap: &DirectorySnap) {
        use crate::chrome::thousands;
        if snap.total == self.counts && !self.status_total.is_empty() {
            return;
        }
        self.counts = snap.total;
        thousands(u64::from(snap.total), &mut self.status_total);
        self.status_total.push_str(if snap.total == 1 {
            " session"
        } else {
            " sessions"
        });
    }
}

/// The window.
// independent switches of the window, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Desk {
    pub(crate) cx: Context,
    pub(crate) wiring: Wiring,
    /// The pictures of the feeds: attachments, diagrams, SVG.
    pub(crate) pictures: Arc<Pictures>,
    pub(crate) config: Config,
    pub(crate) inbox: Arc<Inbox>,
    /// The pull request this window was opened for, when it is a monitoring
    /// window: a handoff compares every field of a request to it before it
    /// treats the request as this window's.
    pub(crate) monitor: Option<crate::monitor::Monitor>,
    pub(crate) local: Option<crate::local::Workspace>,
    pub(crate) shell_copy_reply: Option<(ev_ui::ClipboardRequest, crate::wiring::ShellCopy)>,
    pub(crate) transcript_reads: Vec<crate::wiring::TranscriptRead>,
    /// The notification inbox: the bell's count and its panel.
    pub(crate) notices: crate::inbox::Notices,
    pub(crate) tabs: Tabs<FeedTab>,
    pub(crate) agent_authority: Option<crate::feed::view::AgentAuthority>,
    pub(crate) panes: crate::panes::Arrangement,
    pub(crate) restoring: bool,
    pub(crate) native_browsers: crate::browser::native::NativeBrowsers,
    pub(crate) tab_drag: Option<crate::pane_drag::TabDrag>,
    pub(crate) workbench: crate::workbench::Workbench,
    refinement_owners: Vec<u64>,
    #[cfg(feature = "probe")]
    refinement_work: [usize; 3],
    /// The terminal tabs, listed after the session tabs.
    /// Where the hub gets terminals, kept for a restarted data plane.
    pub(crate) terminal_source: Option<Arc<dyn ev_live::TerminalSource>>,
    pub(crate) sidebar: Sidebar,
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_width: f32,
    /// The Details tab's state of each session: folds and the editor, in
    /// memory only.
    pub(crate) details: rustc_hash::FxHashMap<SessionKey, crate::chrome::details::Details>,
    /// The Files tab's tree of each session, in memory only.
    pub(crate) files: rustc_hash::FxHashMap<SessionKey, crate::chrome::files::Tree>,
    /// The listing and git status answers the Files tab has consumed,
    /// applied or refused as stale: a reader of the window that waits for
    /// an answer it expects to change nothing waits on these.
    pub(crate) files_consumed: (u64, u64),
    /// The file tabs, listed after the session tabs.
    pub(crate) views: crate::views::Views,
    /// The answers of file adapters the window has consumed, applied or
    /// dropped as stale: a reader that waits for an answer expected to
    /// change nothing waits on this.
    pub(crate) documents_consumed: u64,
    /// Frames declared, for the draft editor to tell that it was away.
    pub(crate) draft_frames: u64,
    /// The thread that prepares the composer's images; started with the
    /// first one.
    pub(crate) attach_worker: Option<std::sync::mpsc::Sender<crate::attach_ops::Job>>,
    /// How many answers of attachments the window took.
    pub(crate) attach_consumed: u64,
    pub(crate) forks: crate::fork_ops::Forks,
    pub(crate) questions: crate::question_ops::Questions,
    /// Saves of a title or description the server has not answered.
    pub(crate) details_saves: Vec<crate::details_ops::Save>,
    pub(crate) goal_sent: Vec<crate::details_ops::GoalSent>,
    /// The Plan line of each session that has plan state.
    pub(crate) plans: std::collections::HashMap<SessionKey, crate::plan_ops::PlanCheck>,
    /// Where the Details tab's marks start and what clips them.
    /// Ranges of `marks` and the node each is clipped to.
    pub(crate) mark_clips: Vec<(usize, usize, Id)>,
    pub(crate) strip_spans: Vec<StripSpan>,
    /// The same for the sidebar's edge.
    pub(crate) sidebar_drag: Option<(f32, f32)>,
    /// The search, machine and label filters of the sidebar.
    pub(crate) filters: Filters,
    /// The filters changed: the next frame asks for the rows again.
    pub(crate) filter_dirty: bool,
    /// What the hub's rows were asked for.
    pub(crate) hub_rows: HubRows,
    /// The generation of the directory snapshot last taken from the slot.
    pub(crate) dir_taken: u64,
    /// The machines the filter menu lists, rebuilt with the directory.
    pub(crate) side_machines: Vec<Choice>,
    pub(crate) assistants: crate::assistant_ops::Assistants,
    pub(crate) named_assistants: crate::named_assistants::NamedAssistants,
    /// The generation of the servers' defaults Home last drew.
    pub(crate) defaults_taken: u64,
    /// Home's draft and the directory page's path while their page is
    /// away, for the page that opens next.
    pub(crate) home_kept: crate::start::HomeDraft,
    pub(crate) path_kept: String,
    /// What a screen reader sees of Home's composer.
    pub(crate) home_semantics: crate::home_semantics::HomeSemantics,
    pub(crate) home_images: crate::chrome::attach::Attachments,
    pub(crate) home_owner: u64,
    pub(crate) home_thumbs: Vec<crate::chrome::chips::Thumb>,
    pub(crate) home_image_notice: Option<String>,
    /// Views of a kind this version does not know, read from the records
    /// and written back as they were.
    pub(crate) unknown_views: Vec<crate::record::workbench::OpenView>,
    /// The icons of the chrome, and what this frame draws of them.
    pub(crate) icons: Icons,
    pub(crate) marks: Vec<Mark>,
    pub(crate) work_frames: crate::chrome::statusbar::WorkFrames,
    /// The icons of controls that float (the jump button, the find bar):
    /// they draw in their float's layer (`App::paint_float`).
    pub(crate) float_marks: crate::icons::FloatMarks,
    /// What the reader did in the toolbar this frame.
    pub(crate) toolbar_acts: Vec<Act>,
    /// The tabs visited, for Back and Forward.
    pub(crate) history: History,
    /// A tab was opened in this run: the window is past its first page.
    pub(crate) ever_opened: bool,
    /// The viewer-wide Compact setting.
    pub(crate) compact: Compact,
    /// The Settings tab is the command pane's selection.
    pub(crate) settings_open: bool,
    /// The Home tab is the command pane's selection.
    pub(crate) home_shown: bool,
    /// Home's and Settings' tabs.
    pub(crate) pages: crate::pages::Pages,
    /// The width of the pane Settings shows in, set as it is declared.
    pub(crate) settings_width: Option<f32>,
    /// The menus in the bar carry no key equivalents: a key is being
    /// recorded, and a menu that claimed it would run instead.
    pub(crate) menus_plain: bool,
    /// The Settings page: its tab and what the settings file said.
    pub(crate) settings: crate::settings::State,
    pub(crate) dictation: Option<crate::dictation::Host>,
    pub(crate) voice: crate::voice::Voice,
    pub(crate) voice_ui: crate::voice_ops::VoiceUi,
    /// Retained synthetic component states; absent in normal windows.
    pub(crate) gallery: Option<Box<crate::chrome::gallery::Gallery>>,
    /// The page that starts a session, when one covers the conversation.
    pub(crate) start: Option<crate::start::Start>,
    pub(crate) pending_starts: std::collections::BTreeMap<u64, crate::start::PendingStart>,
    /// The Archives page, while it is open: nothing exists for it
    /// otherwise.
    pub(crate) archives: Option<Box<crate::archives::Library>>,
    /// The machine page, while it is open.
    pub(crate) machine_page: Option<crate::chrome::machine::MachinePage>,
    /// The session whose archive another client's control refused: the
    /// next archive of it takes control.
    pub(crate) archive_armed: Option<SessionKey>,
    /// The session whose "Archiving ..." notice shows: titles repeat, so
    /// only its own completion clears the notice.
    pub(crate) archive_noticed: Option<SessionKey>,
    /// The deletion of archived sessions that runs, and the last ticket
    /// given to one: both outlive the page, which may close meanwhile.
    pub(crate) deleting: Option<crate::archives::Running>,
    pub(crate) delete_ticket: u64,
    /// The context menu of a sidebar row, when one is open.
    pub(crate) row_menu: Option<crate::chrome::rowmenu::RowMenu>,
    pub(crate) link_menu: Option<crate::feed_ops::LinkMenu>,
    /// The view that was just shown takes the keyboard in its next frame.
    pub(crate) focus_view: bool,
    /// Set on the panel under the menu bar item.
    pub(crate) panel: Option<crate::panel::Panel>,
    /// What the panel left to this window, until its session is there.
    pub(crate) panel_job: Option<(Option<SessionKey>, crate::panel::Job)>,
    /// What closed pull request tabs had not posted yet.
    pub(crate) pull_drafts: Vec<crate::review::PullDraft>,
    pub(crate) pull_recovery: Option<crate::review::recovery::Recovery>,
    /// One-shot permission for a detached preview's read to select its editor.
    pub(crate) preview_return: Option<crate::md_preview_ops::PreviewReturn>,
    /// The row of the view menu the keyboard is on.
    pub(crate) view_menu_cursor: std::cell::Cell<usize>,
    pub(crate) view_menu_origin: Option<(crate::panes::PaneId, crate::panes::Resource)>,
    pub(crate) content_focus: Vec<(crate::panes::Resource, Id)>,
    /// Where the keyboard was before the view menu took it.
    pub(crate) focus_was: crate::view_ops::Was,
    /// The context menu of a tab, while it is open.
    pub(crate) tab_menu: Option<crate::chrome::tabmenu::TabMenu>,
    /// The view menu, while it is open: its rows.
    pub(crate) view_menu: Option<Vec<crate::chrome::viewmenu::Item>>,

    pub(crate) styles: Styles,
    pub(crate) palettes: Palettes,
    pub(crate) dark: bool,
    pub(crate) forced: Option<bool>,
    pub(crate) switch_to: Option<bool>,
    pub(crate) keys: Keys,
    pub(crate) persist: Option<Persist>,
    pub(crate) restored: Restored,
    /// The unsent answers of closed tabs.
    pub(crate) closed_answers:
        rustc_hash::FxHashMap<SessionKey, crate::chrome::composer::KeptAnswers>,
    pub(crate) draft_reads: std::collections::BTreeMap<u64, crate::ops::DraftRead>,
    /// Changes when Home's recent sources do: the picker's rows are
    /// made again only then.
    pub(crate) recent_rev: u64,
    pub(crate) owner: Option<Owner>,
    pub(crate) requests: Arc<Requests>,
    pub(crate) requests_seen: u64,
    pub(crate) requests_checked: u64,
    pub(crate) dir_checked: u64,
    thumbnail_directory: (u64, Arc<[ev_live::MachineSnap]>),
    pub(crate) texts: Texts,
    pub(crate) actions: Vec<TabAction>,
    pub(crate) tabs_dirty: bool,
    pub(crate) pending: Vec<Pending>,
    pub(crate) pending_serial: u64,
    pub(crate) scanning: bool,
    pub(crate) scan_gen: u64,
    pub(crate) scan_after: Time,
    pub(crate) clock: Clock,
    pub(crate) retime_at: Option<Time>,
    pub(crate) showcase: Option<Arc<Firehose>>,
    pub(crate) meter: Meter,
    pub(crate) measuring: bool,
    pub(crate) script: Option<Box<dyn Script>>,
    pub(crate) sink: Option<Sink>,
    pub(crate) quit_requested: bool,
    system_quit: Option<(u64, std::time::Instant)>,
    native_quit: Option<u64>,
    pub(crate) local_quit: bool,
    quit_serial: u64,
    quit_save: Option<QuitSave>,
    quit_deadline: Option<Time>,
    /// A second launch or a reopen asked to bring the window forward and
    /// the host has not been reached yet (see `Desk::reach_host`).
    pub(crate) activate: bool,
    /// Minimize the window at the next call that has the host.
    pub(crate) minimize: bool,
    /// The pointer is over the sidebar or it has the keyboard: the order
    /// of its rows holds still.
    pub(crate) sidebar_held: bool,
    /// The window is the one the reader is in.
    pub(crate) window_active: bool,
    /// A click changed state after the tree was declared: one more frame.
    pub(crate) again: bool,
    /// Shared by every ordered mail drain in this frame.
    pub(crate) labels_mail_remaining: u8,
    #[cfg(feature = "probe")]
    pub(crate) labels_mail_pumps: crate::timeline::labels::probe::Pumps,
    /// The app check that asked for this frame, or the driver itself.
    pub(crate) woke: &'static str,
    /// What opens a link: the system's opener, or a test's recorder.
    pub(crate) opener: Box<dyn FnMut(&str) + Send>,
    /// Focus the feed in the next frame.
    pub(crate) focus_feed: bool,
    /// A place the keyboard returns to in the next frame (`None`: the
    /// composer), as a popup closed.
    pub(crate) restore_focus: bool,
    pub(crate) restore_to: Option<ev_ui::Id>,
    pub(crate) palette_return: Option<(crate::pane_ops::Origin, ev_ui::Id)>,
    /// A call of the Details view that was clicked: the row to show once
    /// the conversation's feed is declared.
    pub(crate) pending_jump: Option<(SessionKey, u64)>,
    /// How many answers of file previews were taken (a test's barrier).
    pub(crate) md_previews_consumed: u64,
    /// The active modal and release fence; neither owns a document.
    pub(crate) expansion: crate::expand_ops::Input,
    pub(crate) feed_pan: crate::feed_pan_ops::Input,
    pub(crate) canvas: Option<crate::canvas::Canvas>,
    /// A drawing owned the input batch, even if it closed during build.
    pub(crate) canvas_owned: bool,
    /// A bounded handoff for whole previews removed from file tabs.
    pub(crate) md_retirement: crate::md_preview::Retirement,
    pub(crate) json_worker: crate::json_preview::Worker,
    /// A single in-flight table snapshot for this window.
    pub(crate) table_job: Option<crate::table_preview::Ticket>,
    /// The card of the shell reference under the pointer, as last made.
    pub(crate) ref_card: Option<crate::ref_card::RefCard>,
    pub(crate) ref_card_owner: Option<u64>,
    /// What the previews' derivations wait on, for a test.
    #[cfg(feature = "probe")]
    pub(crate) md_gate: crate::md_preview::Gate,
    /// A line the status bar shows for a few seconds: what a click could
    /// not do yet.
    pub(crate) notice: Option<Notice>,
    /// The image the preview over the window shows.
    pub(crate) preview: Option<(crate::preview::Preview, Option<crate::pane_ops::Origin>)>,
    /// Where the last frame declared the preview and where it drew it.
    pub(crate) preview_frame: crate::preview::Placed,
    pub(crate) svg_detail_admission: std::sync::Weak<()>,
    /// The command palette, while it is open.
    pub(crate) palette: Option<crate::palette::Palette>,
    /// The directory slot's generation the open palette last followed
    /// between frames.
    palette_dir: u64,
    pub(crate) picker_crawl: crate::palette_ops::Crawl,
    /// The sessions shown, the last one most recently.
    pub(crate) used: Vec<SessionKey>,
    /// Where the keyboard could be, as the last frame declared it.
    pub(crate) focused: crate::palette_ops::Focused,
}

impl Drop for Desk {
    fn drop(&mut self) {
        // close and take under one lock: a producer racing this handoff
        // either joined this batch or destroys its own rejected answer
        let queued = self.inbox.close();
        if !queued.is_empty() {
            self.wiring.hub().compute(move || drop(queued), |()| {});
        }
        // also cover a host that tears down without a quit callback;
        // the hub and prepare pool still live while these are handed off
        self.dismiss_expansion(false);
        self.retire_file_previews();
        self.retire_attachment_raster();
        if let Some(canvas) = &self.canvas {
            canvas.drop_photo(&self.pictures);
        }
        #[cfg(feature = "probe")]
        self.md_retirement.hold(false);
    }
}

impl Desk {
    /// Redraws ready SVGs and prepares again only the rows the store reports
    /// for changed geometry or failures. `O(changed keys)`.
    fn pictures_changed(&mut self) -> bool {
        let redraw = self.pictures.take_svg_redraw();
        let changed = self.pictures.changed();
        let mut any = redraw;
        if !self.covered() {
            for i in 0..self.refinement_owners.len() {
                let serial = self.refinement_owners[i];
                if let Some(index) = self.refinement_tab(serial) {
                    #[cfg(feature = "probe")]
                    {
                        self.refinement_work[0] += 1;
                    }
                    any |= self.tabs.get_mut(index).unwrap().data.refinement_changed();
                }
            }
            // only a preview the last paint presented asks
            for preview in self.views.previews_mut() {
                any |= preview.refinement_changed();
            }
        }
        for tab in self.tabs.iter_mut() {
            any |= tab.data.rasters_need_frame(&changed);
            if !changed.is_empty() {
                any |= tab.data.pictures_changed(&changed);
            }
        }
        if !changed.is_empty() {
            any |= self.previews_pictures_changed(&changed);
        }
        any
    }

    pub(crate) fn reconcile_refinement_owners(&mut self) {
        use crate::panes::Resource;
        let covered = self.covered();
        let mut at = 0;
        while at < self.refinement_owners.len() {
            let serial = self.refinement_owners[at];
            if !covered && self.workbench.is_visible(Resource::Session(serial)) {
                at += 1;
                continue;
            }
            self.refinement_owners.swap_remove(at);
            if let Some(index) = self.refinement_tab(serial) {
                #[cfg(feature = "probe")]
                {
                    self.refinement_work[1] += 1;
                }
                self.tabs
                    .get_mut(index)
                    .unwrap()
                    .data
                    .retire_refinement(self.md_retirement.tiles(self.wiring.hub()));
            }
        }
        if !covered {
            for &resource in &self.workbench.visible {
                if let Resource::Session(serial) = resource
                    && !self.refinement_owners.contains(&serial)
                {
                    self.refinement_owners.push(serial);
                }
            }
        }
        // a preview that the last paint did not present lets its detail go
        let retirement = self.md_retirement.tiles(self.wiring.hub());
        for preview in self.views.previews_mut() {
            preview.reconcile_refinement(retirement);
        }
    }

    fn refinement_tab(&mut self, serial: u64) -> Option<usize> {
        let index = self.tabs.find_serial(serial);
        #[cfg(feature = "probe")]
        {
            self.refinement_work[2] += index.map_or_else(|| self.tabs.iter().count(), |at| at + 1);
        }
        index
    }

    #[cfg(feature = "probe")]
    pub fn sample_idle_refinement(&mut self) {
        assert_eq!(
            self.pictures.changed(),
            [] as [(ev_live::SessionKey, u64); 0]
        );
        assert!(!self.pictures_changed());
    }

    #[cfg(feature = "probe")]
    pub fn refinement_work(&self) -> [usize; 3] {
        self.refinement_work
    }

    #[cfg(feature = "probe")]
    pub fn hold_refinement_admissions(&self) -> impl FnOnce() + 'static {
        self.pictures.refinement.hold_all(&self.cx.waker)
    }

    #[cfg(feature = "probe")]
    pub fn overview_gate(&self) -> crate::md_preview::Gate {
        self.pictures.overview_gate.clone()
    }

    #[cfg(feature = "probe")]
    pub fn refinement_gate(&self) -> crate::md_preview::Gate {
        self.pictures.refinement.gate.clone()
    }

    /// Locks the Mermaid layout cache while a probe exercises the UI try-lock path.
    #[cfg(feature = "probe")]
    pub fn hold_diagram_layout_cache(&self) -> impl FnOnce(&mut dyn FnMut()) + use<> {
        let pictures = Arc::clone(&self.pictures);
        move |paint| pictures.with_layout_cache_held(paint)
    }

    /// How many images the store is loading now: a screenshot waits for
    /// none.
    pub fn pictures_pending(&self) -> usize {
        self.pictures.store().stats().pending
    }

    /// The current transient notice, if there is one.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_ref().map(|n| n.text.as_str())
    }
}

/// How long a transient notice stays visible.
pub(crate) const NOTICE_FOR: Duration = Duration::from_secs(6);

/// The surface that initiated a transient notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeHost {
    Home,
    Resource(crate::panes::Resource),
    Window,
}

/// A timed notice follows its original resource across focus changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Notice {
    pub(crate) host: NoticeHost,
    pub(crate) presented: bool,
    pub(crate) text: String,
    /// When it goes; set when the first frame shows it.
    pub(crate) until: Option<Time>,
}

impl Notice {
    /// A hidden or retired host leaves the notice for the window overlay.
    pub(crate) fn present(notice: &mut Option<Self>, host: NoticeHost) -> Option<&str> {
        let notice = notice.as_mut().filter(|notice| notice.host == host)?;
        notice.presented = true;
        Some(&notice.text)
    }
}

/// Opens `url` with the system's opener. The host's own `open_url` is
/// out of reach of a click: `ev_ui` hands `App::event` no pointer events,
/// and a click is handled while the frame is built, where there is no
/// host. `open` and `xdg-open` take any URL or path.
pub(crate) fn open_url(url: &str) {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// How the pictures fetch a blob: through the hub that `wiring` holds.
fn fetch_of(wiring: &Wiring) -> Fetch {
    let blobs = wiring.hub().blobs();
    Arc::new(move |session, reference, cancel, done| {
        blobs.load_until(session, reference, cancel, done);
    })
}

/// The directory snapshots show the same totals and machines.
fn same_status(a: &DirectorySnap, b: &DirectorySnap) -> bool {
    a.total == b.total
        && (Arc::ptr_eq(&a.machines, &b.machines)
            || (a.machines.len() == b.machines.len()
                && a.machines
                    .iter()
                    .zip(b.machines.iter())
                    .all(|(x, y)| x.name == y.name && x.status == y.status)))
}

/// The store the window draws images from.
fn store_of(cx: &Context, images: Option<ImageStore>) -> ImageStore {
    match images {
        Some(store) => {
            let waker = cx.waker.clone();
            store.set_waker(Arc::new(move || waker.wake()));
            store
        }
        // the process's store is the one the window's renderer takes, and
        // `ev_ui::run` wakes the window through it
        None => ImageStore::process(),
    }
}

/// The window's inbox, fed by the launches a second process hands over:
/// they arrive on the listener's thread and are handled on the window's.
fn inbox_of(cx: &Context, owner: Option<&mut Owner>) -> Arc<Inbox> {
    let inbox = Arc::new(Inbox::default());
    if let Some(owner) = owner {
        let (inbox, waker) = (Arc::clone(&inbox), cx.waker.clone());
        let _ = owner.forward(move |request| inbox.push(Mail::Request(request), &waker));
    }
    inbox
}

impl Desk {
    /// The window, with the data plane started, the records applied, and
    /// the command line handled.
    #[allow(clippy::too_many_lines)] // one literal of the window's fields
    pub fn new(cx: &Context, setup: Setup) -> Desk {
        let Setup {
            source,
            config,
            keys,
            persist,
            restored,
            mut owner,
            forced_dark,
            trace,
            clock,
            firehose,
            launch,
            open,
            images,
            terminals,
            files,
            dictation,
            gallery,
            #[cfg(target_os = "macos")]
            browser_url,
            panel,
        } = setup;
        let styles = Styles::new(&*cx.shaper);
        let dark = forced_dark.unwrap_or(cx.appearance == ev_host::Appearance::Dark);
        let wiring = Wiring::new(source, cx.waker.clone(), config.clone());
        if let Some(terminals) = &terminals {
            wiring.hub().set_terminal_source(Arc::clone(terminals));
        }
        let pictures = Arc::new(Pictures::new(store_of(cx, images), fetch_of(&wiring)));
        pictures.set_dark(dark);
        let inbox = inbox_of(cx, owner.as_mut());
        let notices = crate::inbox::Notices::new(wiring.hub());
        let monitor = match &launch {
            Launch::Monitor(target) => Some(target.clone()),
            _ => None,
        };
        let mut desk = Desk {
            cx: cx.clone(),
            wiring,
            pictures,
            config,
            inbox,
            monitor,
            local: None,
            shell_copy_reply: None,
            transcript_reads: Vec::new(),
            notices,
            tabs: Tabs::default(),
            agent_authority: None,
            panes: crate::panes::Arrangement::default(),
            restoring: true,
            native_browsers: crate::browser::native::NativeBrowsers::default(),
            tab_drag: None,
            workbench: crate::workbench::Workbench::default(),
            refinement_owners: Vec::new(),
            #[cfg(feature = "probe")]
            refinement_work: [0; 3],
            terminal_source: terminals,
            sidebar: Sidebar::new(cx, styles, clock()),
            sidebar_open: restored.sidebar_open,
            sidebar_width: restored.sidebar_width,
            details: rustc_hash::FxHashMap::default(),
            mark_clips: Vec::with_capacity(4),
            strip_spans: Vec::with_capacity(4),
            details_saves: Vec::new(),
            goal_sent: Vec::new(),
            plans: std::collections::HashMap::new(),
            files: rustc_hash::FxHashMap::default(),
            files_consumed: (0, 0),
            views: crate::views::Views::default(),
            documents_consumed: 0,
            draft_frames: 0,
            attach_worker: None,
            attach_consumed: 0,
            forks: crate::fork_ops::Forks::default(),
            questions: crate::question_ops::Questions::default(),
            sidebar_drag: None,
            filters: Filters::default(),
            filter_dirty: false,
            hub_rows: HubRows::default(),
            dir_taken: 0,
            side_machines: Vec::new(),
            assistants: crate::assistant_ops::Assistants::default(),
            named_assistants: crate::named_assistants::NamedAssistants::default(),
            defaults_taken: 0,
            home_kept: crate::start::HomeDraft::default(),
            path_kept: String::new(),
            home_semantics: crate::home_semantics::HomeSemantics::default(),
            home_images: crate::chrome::attach::Attachments::local(),
            home_owner: crate::attach_ops::home_owner(),
            home_thumbs: Vec::new(),
            home_image_notice: None,
            unknown_views: Vec::new(),
            icons: Icons::new(cx.atlas.clone()),
            marks: Vec::with_capacity(32),
            work_frames: crate::chrome::statusbar::WorkFrames::default(),
            float_marks: crate::icons::FloatMarks::with_capacity(8),
            toolbar_acts: Vec::with_capacity(4),
            history: History::default(),
            ever_opened: false,
            compact: restored.compact,
            settings_open: false,
            home_shown: false,
            pages: crate::pages::Pages::default(),
            settings_width: None,
            voice: crate::voice::Voice::default(),
            voice_ui: crate::voice_ops::VoiceUi::default(),
            menus_plain: false,
            settings: crate::settings::State::new(files),
            dictation,
            gallery: gallery.map(|section| Box::new(crate::chrome::gallery::Gallery::new(section))),
            start: None,
            pending_starts: BTreeMap::default(),
            draft_reads: BTreeMap::default(),
            archives: None,
            machine_page: None,
            archive_armed: None,
            archive_noticed: None,
            deleting: None,
            delete_ticket: 0,
            row_menu: None,
            link_menu: None,
            tab_menu: None,
            view_menu: None,
            focus_view: false,
            panel: panel.then(Default::default),
            panel_job: None,
            pull_drafts: Vec::new(),
            pull_recovery: None,
            preview_return: None,
            view_menu_cursor: std::cell::Cell::new(0),
            view_menu_origin: None,
            content_focus: Vec::new(),
            focus_was: crate::view_ops::Was::None,
            styles,
            palettes: Palettes::default(),
            dark,
            forced: forced_dark,
            switch_to: None,
            keys,
            persist,
            restored,
            closed_answers: rustc_hash::FxHashMap::default(),
            recent_rev: 0,
            owner,
            requests: Arc::new(Requests::default()),
            requests_seen: 0,
            requests_checked: 0,
            dir_checked: 0,
            thumbnail_directory: (0, Arc::default()),
            texts: Texts::default(),
            actions: Vec::with_capacity(4),
            tabs_dirty: false,
            pending: Vec::new(),
            pending_serial: 0,
            scanning: false,
            scan_gen: u64::MAX,
            scan_after: Time::default(),
            clock,
            retime_at: None,
            showcase: firehose,
            meter: Meter::new(trace),
            measuring: trace,
            script: None,
            sink: None,
            quit_requested: false,
            system_quit: None,
            native_quit: None,
            local_quit: false,
            quit_serial: 0,
            quit_save: None,
            quit_deadline: None,
            activate: false,
            minimize: false,
            sidebar_held: false,
            window_active: true,
            again: false,
            labels_mail_remaining: 32,
            #[cfg(feature = "probe")]
            labels_mail_pumps: crate::timeline::labels::probe::Pumps::default(),
            woke: "driver",
            opener: Box::new(open_url),
            focus_feed: false,
            restore_focus: false,
            restore_to: None,
            palette_return: None,
            pending_jump: None,
            md_previews_consumed: 0,
            expansion: crate::expand_ops::Input::default(),
            feed_pan: crate::feed_pan_ops::Input::default(),
            canvas: None,
            canvas_owned: false,
            md_retirement: crate::md_preview::Retirement::default(),
            json_worker: crate::json_preview::Worker::default(),
            table_job: None,
            ref_card: None,
            ref_card_owner: None,
            #[cfg(feature = "probe")]
            md_gate: crate::md_preview::Gate::default(),
            notice: None,
            preview: None,
            preview_frame: crate::preview::Placed::default(),
            svg_detail_admission: std::sync::Weak::new(),
            palette: None,
            palette_dir: 0,
            picker_crawl: crate::palette_ops::Crawl::default(),
            used: Vec::new(),
            focused: crate::palette_ops::Focused::default(),
        };
        desk.restore_home_draft();
        desk.load_forks();
        desk.load_questions();
        desk.apply_seen();
        desk.restore(launch, &open);
        #[cfg(target_os = "macos")]
        if let (Some(url), Some(owner)) = (browser_url, open.first()) {
            desk.open_browser_in(desk.panes.command(), owner, &url);
        }
        if gallery.is_some() || panel {
            desk.set_sidebar_open(false);
        }
        desk
    }

    /// Replaces the record of what the reader has seen: the scripted
    /// screenshots start it at a date before their sessions.
    pub fn set_seen_record(&mut self, seen: crate::record::Seen) {
        self.restored.seen = seen;
        self.apply_seen();
    }

    /// Gives the sidebar what the records say the reader has seen.
    fn apply_seen(&mut self) {
        let index = std::sync::Arc::new(crate::sidebar::SeenIndex::new(&self.restored.seen));
        self.sidebar.set_seen(index);
    }

    /// Restores the tabs, opens what the command line named.
    fn restore(&mut self, launch: Launch, open: &[SessionKey]) {
        let tabs = self.restored.tabs.clone();
        for key in tabs.iter().chain(open) {
            self.open_tab(key);
        }
        // opening activates each tab: put the remembered one back, and
        // with nothing remembered show the first
        let active = self.restored.active.filter(|&at| at < self.tabs.len());
        if let Some(at) = active.or((!open.is_empty()).then_some(0)) {
            self.activate_tab(at);
        }
        self.tabs_changed();
        // after the session tabs settled: showing a file leaves them as
        // they are
        let files = std::mem::take(&mut self.restored.files);
        self.restore_file_tabs(&files);
        self.restore_terminals();
        self.restore_views();
        self.restore_arrangement();
        if open.is_empty()
            && let Some(persist) = &self.persist
        {
            persist.placement_baseline(self.saved_arrangement());
        }
        self.restoring = false;
        match launch {
            Launch::Activate => {}
            Launch::Editor(target) => self.open_local_workspace(target),
            Launch::Settings => self.set_settings_open(true),
            Launch::Cluster(id) => self.want(&id, false),
            Launch::Local(id) => self.want(&id, true),
            Launch::Review(root) => self.open_local_review(root),
            Launch::Monitor(target) => self.open_pull_review(&target),
        }
    }

    /// The theme for the first frame.
    pub fn theme(&self) -> Theme {
        let theme = make_theme(&*self.cx.shaper, self.dark);
        if self.panel.is_some() {
            crate::panel::clear(theme)
        } else {
            theme
        }
    }

    /// Installs a script that steers the window.
    pub fn set_script(&mut self, script: Box<dyn Script>) {
        self.script = Some(script);
        self.measuring = true;
    }

    /// Replaces what opens a link (tests record instead of opening).
    pub fn set_opener(&mut self, opener: Box<dyn FnMut(&str) + Send>) {
        self.opener = opener;
    }

    /// Sets where captured frames go.
    pub fn set_sink(&mut self, sink: Sink) {
        self.sink = Some(sink);
    }

    /// Switches the palette, and nothing else, in the frame being built.
    pub fn set_dark(&mut self, ui: &mut Ui, dark: bool) {
        self.dark = dark;
        self.views.set_term_dark(dark);
        ui.set_palette(self.palettes.get(dark).clone());
        // diagrams draw in the colors of the theme: their rows prepare
        // again, and the other theme's tiles stay until the new ones are
        // ready
        if self.pictures.set_dark(dark) {
            for tab in self.tabs.iter_mut() {
                let rows = tab.data.diagram_rows();
                tab.data.theme_changed(&rows);
            }
            self.previews_theme_changed();
        }
    }

    /// Whether the dark palette is in use.
    pub fn dark(&self) -> bool {
        self.dark
    }

    /// The icons the last frame declared, in order: what tests read of
    /// what the chrome draws, since the marks are drawn outside the
    /// toolkit's tree.
    pub fn icons_declared(&self) -> impl Iterator<Item = crate::icons::Icon> + '_ {
        self.marks.iter().map(|mark| mark.icon)
    }

    /// The open views.
    pub fn views(&self) -> &crate::views::Views {
        &self.views
    }

    /// The pull request this window monitors, when it is a monitoring window.
    pub fn monitor(&self) -> Option<&crate::monitor::Monitor> {
        self.monitor.as_ref()
    }

    /// The terminal views.
    pub fn terms(&self) -> crate::views::Terms<'_> {
        crate::views::Terms::new(&self.views)
    }

    /// The tabs.
    pub fn tabs(&self) -> &Tabs<FeedTab> {
        &self.tabs
    }

    /// The sidebar.
    pub fn sidebar(&mut self) -> &mut Sidebar {
        &mut self.sidebar
    }

    /// The active tab's feed.
    pub fn feed(&mut self) -> Option<&mut FeedTab> {
        self.tabs.active_tab_mut().map(|tab| &mut tab.data)
    }

    /// The mail of second launches.
    pub fn inbox(&self) -> &Arc<Inbox> {
        &self.inbox
    }

    /// The data plane's hub.
    pub fn hub(&self) -> &Hub {
        self.wiring.hub()
    }

    /// The synthetic source, in the showcase.
    pub fn firehose(&self) -> Option<&Arc<Firehose>> {
        self.showcase.as_ref()
    }

    /// Whether the sidebar shows.
    pub fn sidebar_open(&self) -> bool {
        self.sidebar_open
    }

    /// How many folder listings the Files tab has consumed, whether it
    /// applied them or refused them as older than a newer request.
    pub fn listings_consumed(&self) -> u64 {
        self.files_consumed.0
    }

    /// How many git status answers the Files tab has consumed, applied or
    /// refused.
    pub fn statuses_consumed(&self) -> u64 {
        self.files_consumed.1
    }

    /// How many answers of file adapters the window has consumed,
    /// applied or dropped as out of date.
    pub fn documents_consumed(&self) -> u64 {
        self.documents_consumed
    }

    /// Whether mail from other threads waits for the next frame: a flag
    /// read. A test that must have an answer and keys meet in one frame
    /// waits on it.
    pub fn mail_waiting(&self) -> bool {
        self.inbox.waiting()
    }

    /// The file tabs.
    pub fn file_tabs(&self) -> crate::views::Files<'_> {
        crate::views::Files::new(&self.views)
    }

    /// The sidebar's filters.
    pub fn sidebar_filter(&self) -> &Filters {
        &self.filters
    }

    /// Whether the Settings tab is what the command pane shows.
    pub fn settings_open(&self) -> bool {
        self.settings_open
    }

    /// Whether the Home tab is what the command pane shows.
    pub fn home_shown(&self) -> bool {
        self.home_shown
    }

    /// Shows or hides the sidebar.
    pub fn set_sidebar_open(&mut self, open: bool) {
        if self.sidebar_open != open {
            self.toggle_sidebar();
        }
    }

    /// Shows or hides the page of every button kind and state.
    pub fn set_buttons_gallery(&mut self, open: bool) {
        self.gallery = open.then(|| {
            Box::new(crate::chrome::gallery::Gallery::new(
                crate::chrome::gallery::Section::Buttons,
            ))
        });
    }

    /// Opens the Settings tab, or selects it where it is; or closes it.
    /// Closing asks nothing: unsaved edits stay in the settings for the
    /// tab that opens next.
    pub fn set_settings_open(&mut self, open: bool) {
        use crate::pages::Page;
        use crate::panes::Resource;
        if open {
            // the pages that cover the column give way to the tab
            self.close_archives();
            self.close_machine_page();
            let (serial, created) = self.pages.open(Page::Settings);
            if created {
                self.settings.providers.cancel_recovery();
            }
            let page = Resource::Page(serial);
            if !self.panes.select(page) {
                self.panes.place(self.panes.command(), page);
            }
        } else if let Some(serial) = self.pages.close(Page::Settings) {
            self.settings.providers.cancel_recovery();
            self.panes.remove(Resource::Page(serial));
        }
        self.derive_selection();
    }

    /// The sidebar's width.
    pub fn sidebar_width(&self) -> f32 {
        self.sidebar_width
    }

    /// A quit has begun, and saves what is open.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn quitting(&self) -> bool {
        self.system_quit.is_some()
    }

    /// Whether the window asked to quit (headless runs record it).
    pub fn quit_requested(&self) -> bool {
        self.quit_requested
    }

    /// A request to bring the window forward is waiting for the host.
    pub fn activation_pending(&self) -> bool {
        self.activate
    }

    /// The session of the active tab.
    pub fn active_key(&self) -> Option<&SessionKey> {
        match self.command_resource() {
            // behind Home or Settings, the conversation last active
            Some(crate::panes::Resource::Page(_)) => self
                .tabs
                .active()
                .and_then(|at| self.tabs.get(at))
                .map(|tab| &tab.key),
            resource => resource.and_then(|resource| self.resource_owner(resource)),
        }
    }

    /// The commands' outcomes as the window shows them.
    pub fn requests(&self) -> &Arc<Requests> {
        &self.requests
    }

    /// Ends the data plane of the showcase and starts another over
    /// `source`: the tabs are released and `open` are opened. The scripted
    /// run uses it to measure each load on its own.
    pub fn restart(
        &mut self,
        source: Arc<dyn Source>,
        firehose: Arc<Firehose>,
        open: &[SessionKey],
    ) {
        while !self.tabs.is_empty() {
            if let Some(mut tab) = self.tabs.close(0) {
                self.drop_chips(&mut tab.data);
                tab.data
                    .retire_refinement(self.md_retirement.tiles(self.wiring.hub()));
                tab.data.release(self.wiring.hub());
            }
        }
        // The showcase's scripted run is the only caller, and it never has
        // records (`showcase::setup` sets none; only `entry::real_setup`
        // does). So dropping the terminals here, which cancels the closes
        // in flight and forgets their ids, can never lose an id from a
        // saved workbench.
        debug_assert!(
            self.persist.is_none(),
            "restart is for the showcase, which keeps no records"
        );
        self.views.detach_terms();
        self.panes = crate::panes::Arrangement::default();
        self.workbench.invalidate_layout();
        // timeline watches belong to the hub being replaced
        let timelines: Vec<u64> = self
            .views
            .iter()
            .filter(|v| matches!(v.body, crate::views::Body::Timeline(_)))
            .map(|v| v.serial)
            .collect();
        for serial in timelines {
            self.views.remove(serial);
        }
        self.wiring = Wiring::new(source, self.cx.waker.clone(), self.config.clone());
        if let Some(terminals) = &self.terminal_source {
            self.wiring.hub().set_terminal_source(Arc::clone(terminals));
        }
        self.notices = crate::inbox::Notices::new(self.wiring.hub());
        self.named_assistants.reset();
        self.pictures.set_fetch(fetch_of(&self.wiring));
        self.close_preview();
        self.notice = None;
        self.showcase = Some(firehose);
        self.sidebar = Sidebar::new(&self.cx, self.styles, (self.clock)());
        self.apply_seen();
        self.texts = Texts::default();
        self.requests = Arc::new(Requests::default());
        (self.requests_seen, self.requests_checked, self.dir_checked) = (0, 0, 0);
        self.thumbnail_directory = (0, Arc::default());
        // the new directory counts its generations from the start: one
        // that equals the old world's would never be taken
        self.dir_taken = 0;
        self.defaults_taken = 0;
        self.hub_rows.sent = None;
        self.set_settings_open(false);
        self.archives = None;
        self.machine_page = None;
        for key in open {
            self.open_tab(key);
        }
        if !open.is_empty() {
            self.activate_tab(0);
        }
        // home left open would cover the new world. the create it may wait
        // for went to the old hub, so it owns nothing any more.
        if let Some(start) = &mut self.start {
            start.prep = None;
        }
        self.close_start();
        self.tabs_changed();
    }

    // -- the frame ---------------------------------------------------------

    fn build_underlay(&mut self, ui: &mut Ui) {
        let mut completed_starts = Vec::new();
        let reloads = self.handle_mail(ui, &mut completed_starts, Duration::from_millis(2));
        self.apply_pane_drop(ui);
        self.prepare_workbench(ui);
        self.sync_preview_disks();
        self.sync(ui);
        // after the snapshots moved: a session whose follow came back sends
        // its lost card replies again. no work while none is on its way.
        self.observe_question_follows();
        self.declare(ui);
        for serial in reloads {
            self.settle_file_reload(ui, serial);
        }
        self.settle_fork_draft();
        // what the reader typed in this frame is recorded in this frame:
        // no later frame is promised
        self.remember_draft();
        // clicks and keys of this frame's widgets are applied after the
        // tree is built, so the declaration did not change under them
        self.apply_tab_actions();
        self.settle_local_close();
        // A close click on the presented pending tab must get to ask
        // about discarding its draft before Ready can hand it off.
        for (serial, answer) in completed_starts {
            self.pending_created(serial, answer);
        }
        self.apply_toolbar_acts();
        self.apply_inbox();
        self.settle_named_opens();
        self.settle_details_saves(ui.focused());
        self.place_completed_fork(ui.focused());
    }

    /// Brings every snapshot the window shows up to date.
    fn sync(&mut self, ui: &mut Ui) {
        self.sync_directory();
        self.sync_named_assistants(ui);
        self.sync_assistants(ui);
        self.sync_transcripts();
        self.run_panel_job();
        self.sync_archives();
        self.sync_machine_page();
        self.notices.take();
        self.notices.build((self.clock)());
        let generation = self.wiring.requests().generation();
        if generation != self.requests_seen {
            self.requests = self.wiring.requests().load();
            self.requests_seen = generation;
            self.observe_requests();
            self.settle_file_claims();
            // chips an accepted message took with it
            self.forget_icons();
        }
        let hub = self.wiring.hub();
        let covered = self.covered();
        let workbench = &self.workbench;
        let mut jump = None;
        for tab in self.tabs.iter_mut() {
            tab.data.reconcile_restored(hub);
            let feed =
                !covered && workbench.is_visible(crate::panes::Resource::Session(tab.serial));
            let facts = !covered && crate::pane_ops::facts_visible(workbench, &tab.key);
            let details_shown = !covered && crate::pane_ops::details_visible(workbench, &tab.key);
            tab.data.observe_decision(hub, &self.requests);
            if feed {
                tab.data.sync(hub, ui);
                let opened = tab.data.frame_search(ui);
                let revealed = tab.data.frame_reveal(ui);
                if (opened || revealed)
                    && let Some(persist) = &self.persist
                {
                    persist.folds(&tab.key, &tab.data, self.compact);
                }
            }
            if facts {
                tab.data.sync_facts(hub);
            } else if !feed {
                tab.data.glance(hub);
            }
            if details_shown {
                let details = self.details.entry(tab.key.clone()).or_default();
                details.poll_calls(hub, &tab.key, &self.cx.waker, true);
                if tab.data.named_assistant_title.is_none() {
                    details.poll_schedules(hub, &tab.key, tab.data.snapshot(), &self.cx.waker);
                }
                if let Some(id) = details.take_jump() {
                    jump = Some((tab.key.clone(), id));
                }
            }
        }
        for (key, details) in &mut self.details {
            if covered || !crate::pane_ops::details_visible(workbench, key) {
                details.leave_calls();
            }
        }
        self.send_held_behind();
        // the conversation shows first and the feed jumps in the frame
        // that declares it: its surface may not have been laid out yet
        if let Some((key, row)) = jump {
            self.pending_jump = Some((key.clone(), row));
            self.open_session(&key);
        }
        self.sync_watches();
        self.sync_terminals();
        self.see_active();
        self.keep_time(ui);
        self.remember();
        self.remember_draft();
    }

    /// Notes the latency marks of each painted feed (`ev_live::trace`):
    /// the snapshot it presents, and that its rows are in view.
    #[cfg(feature = "probe")]
    fn trace_paint(&mut self) {
        use ev_live::trace::{Hop, mark, on, session};
        if !on() {
            return;
        }
        if self.covered() {
            return;
        }
        let workbench = &self.workbench;
        for tab in self
            .tabs
            .iter_mut()
            .filter(|tab| workbench.is_visible(crate::panes::Resource::Session(tab.serial)))
        {
            let (key, now) = (session(&tab.key.id), std::time::Instant::now());
            mark(Hop::Presented, key, tab.data.snapshot().generation, 0, now);
            if tab
                .data
                .view()
                .layout()
                .is_some_and(|layout| !layout.rows_in_view.is_empty())
            {
                mark(Hop::OpenContent, key, 0, 0, now);
            }
        }
    }

    /// Lets every tab's composer follow the fates of its requests, as a
    /// frame does when the hub published new ones.
    pub fn observe_requests(&mut self) {
        let hub = self.wiring.hub();
        for tab in self.tabs.iter_mut() {
            tab.data.composer.observe(hub, &self.requests, &tab.key);
            tab.data.observe_decision(hub, &self.requests);
        }
        self.observe_question_fates();
    }

    /// The last generation the held sidebar refreshed, even if no facts
    /// changed and no frame was needed.
    pub fn held_directory_seen(&self) -> u64 {
        self.sidebar.held_seen()
    }

    /// The pointer is over the sidebar or the sidebar has the keyboard.
    fn holds_order(&self) -> bool {
        self.sidebar_held && !self.sidebar.is_empty()
    }

    /// Marks each session on screen as seen, at most every two seconds: its
    /// row in the sidebar loses a new result. The mark is a few seconds
    /// ahead of the clock, so what the session does while the reader
    /// watches is not a new result when it ends.
    fn see_active(&mut self) {
        let hidden = |panel: &crate::panel::Panel| !panel.on_screen();
        if self.covered() || self.panel.as_ref().is_some_and(hidden) {
            return;
        }
        let now = (self.clock)();
        let at = now + SEEN_AHEAD_MS;
        // empty but every two seconds: it allocates nothing
        let mut seen = Vec::new();
        for tab in self.tabs.iter_mut().filter(|tab| {
            self.workbench
                .is_visible(crate::panes::Resource::Session(tab.serial))
        }) {
            if tab
                .data
                .seen_at
                .is_some_and(|seen| now - seen < SEEN_EVERY_MS)
            {
                continue;
            }
            tab.data.seen_at = Some(now);
            seen.push(tab.key.clone());
        }
        for key in seen {
            self.saw(&key, at);
            if let Some(panel) = &mut self.panel {
                panel.act(crate::panel::Act::Seen(key, at));
            }
        }
    }

    /// Notes that the reader has seen the session up to `at`.
    pub(crate) fn saw(&mut self, key: &SessionKey, at: i64) {
        let index = self.sidebar.seen_index().with(key, at);
        self.sidebar.set_seen(index);
        if let (Some(persist), Some(time)) =
            (&self.persist, chrono::DateTime::from_timestamp_millis(at))
        {
            persist.see(key, time.fixed_offset());
        }
    }

    /// Moves the sidebar's clock when it is due, and asks for the frame
    /// after it.
    fn keep_time(&mut self, ui: &mut Ui) {
        let now = ui.frame_time().now;
        match self.retime_at {
            Some(at) if now < at => {}
            _ => {
                self.sidebar.retime((self.clock)());
                self.retime_at = Some(now + RETIME_EVERY);
                ui.request_frame_at(now + RETIME_EVERY);
            }
        }
    }

    /// Hands the records what changed: the tabs, the active feed's
    /// anchor. Nothing here waits or allocates unless something changed.
    pub(crate) fn remember(&mut self) -> bool {
        let Some(persist) = &self.persist else {
            return true;
        };
        let anchors_saved = self.remember_anchors(persist);
        if self.tabs_dirty {
            persist.arrangement(self.saved_arrangement());
            persist.files(&self.open_files());
            persist.views(&self.open_views());
            persist.terminals(
                self.views.term_ids().map(|(key, id)| (key, &**id)),
                self.terms().shown_index(),
            );
            self.tabs_dirty = false;
        }
        anchors_saved
    }

    fn remember_anchors(&self, persist: &Persist) -> bool {
        let mut anchors_saved = true;
        for tab in self
            .tabs
            .iter()
            .filter(|tab| self.resource_visible(crate::panes::Resource::Session(tab.serial)))
        {
            let anchor = match tab.data.anchor() {
                Anchor::Tail => None,
                Anchor::Row { id, offset } => Some((id, offset)),
            };
            anchors_saved &= persist.anchor(&tab.key, anchor, tab.data.following());
        }
        anchors_saved
    }

    /// What a click on a sidebar row does.
    pub(crate) fn click_row(&mut self, index: usize) {
        if let Some(key) = self.sidebar.key_at(index) {
            self.open_session(&key);
        }
    }

    /// Toggles one fold of the active feed without changing Compact.
    pub fn toggle_fold(&mut self, index: usize) -> Option<(u64, bool)> {
        let tab_index = self.tabs.active()?;
        self.toggle_fold_at(tab_index, index)
    }

    pub(crate) fn toggle_fold_at(&mut self, tab_index: usize, index: usize) -> Option<(u64, bool)> {
        self.again = true;
        let toggled = self.tabs.get_mut(tab_index)?.data.toggle(index)?;
        self.remember_folds_at(tab_index);
        Some(toggled)
    }

    /// Whether activity groups start collapsed.
    pub fn compact(&self) -> bool {
        self.compact.on()
    }

    /// Turns Compact on or off for every conversation: the groups follow
    /// it, and the folds the reader chose in them are dropped.
    pub fn set_compact(&mut self, on: bool) {
        if self.compact.on() == on {
            return;
        }
        self.compact = self.compact.toggled(on);
        for tab in self.tabs.iter_mut() {
            tab.data.set_compact(on);
        }
        self.again = true;
        if let Some(persist) = &self.persist {
            persist.compact(
                self.compact,
                self.tabs.iter().map(|tab| (&tab.key, &tab.data)),
            );
        }
    }

    /// Sends the decision of the approval that waits.
    // used by the macOS viewer only
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn decide(&mut self, approved: bool) {
        let Some(tab_index) = self.tabs.active() else {
            return;
        };
        self.decide_at(tab_index, approved);
    }

    pub(crate) fn decide_at(&mut self, tab_index: usize, approved: bool) {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let shown = tab.data.snapshot();
        let Some(row) = shown.approval_row else {
            return;
        };
        let Some(target) = crate::chrome::composer::decision::Target::displayed(shown, row) else {
            return;
        };
        let slot = tab.data.slot().clone();
        tab.data.composer.begin_decision(
            self.wiring.hub(),
            &self.requests,
            &tab.key,
            &slot,
            target,
            approved,
        );
    }

    /// The id of the sidebar's row for the active session, or for the one
    /// that started it.
    pub(crate) fn active_row_id(&self) -> Option<u64> {
        self.tabs
            .active_tab()
            .map(|tab| self.sidebar.row_id_of(&tab.key))
    }

    /// The session the reader is in. A page such as "New session" is in
    /// none, though commands still name the last one (see `derive_active`).
    pub(crate) fn shown_tab(&self) -> Option<&crate::tabs::Tab<FeedTab>> {
        let page = match self.command_resource() {
            Some(crate::panes::Resource::Page(serial)) => self.pages.kind(serial),
            _ => None,
        };
        self.tabs
            .active_tab()
            .filter(|_| page.is_none_or(|page| page == crate::pages::Page::Pending))
    }

    /// The id of the sidebar's row for the session the reader is in, or for
    /// the one that started it.
    pub(crate) fn shown_row_id(&self) -> Option<u64> {
        self.shown_tab().map(|tab| self.sidebar.row_id_of(&tab.key))
    }

    /// Applies what the user did in the tab bar.
    pub(crate) fn apply_tab_actions(&mut self) {
        let actions = std::mem::take(&mut self.actions);
        for action in &actions {
            match *action {
                TabAction::Activate(resource) => self.show_resource(resource),
                TabAction::Close(resource) => self.close_resource(resource),
                TabAction::ToggleSidebar => self.toggle_sidebar(),
                TabAction::ViewMenu(origin) => self.toggle_view_menu_at(origin),
                // taken where the pointer is known, in the declaration
                TabAction::Context(_) => {}
            }
        }
        self.actions = actions;
        self.actions.clear();
        self.apply_file_closes();
    }

    /// Does what needs the host and could not be done where it was
    /// asked: `App::build` and `App::wake` have no host in reach, so a
    /// second launch raises `activate` for `after_build` to flush.
    fn reach_host(&mut self, cx: &mut EventCx) {
        if std::mem::take(&mut self.activate) {
            let id = cx.window();
            cx.host().activate_window(id);
        }
        if std::mem::take(&mut self.local_quit) {
            self.begin_quit(cx.host(), None);
        }
        if std::mem::take(&mut self.minimize) {
            let id = cx.window();
            if let Some(window) = cx.host().window(id) {
                window.minimize();
            }
        }
    }

    /// The host drives the release deadline even when no window draws.
    fn drive_quit(&mut self, host: &mut dyn ev_host::Host) {
        let Some(deadline) = self.quit_deadline else {
            return;
        };
        if self.voice.releasing() && host.now() < deadline {
            return;
        }
        self.quit_deadline = None;
        host.cancel_timer(VOICE_QUIT_TIMER);
        self.owner = None;
        if let Some(token) = self.native_quit.take() {
            host.resolve_quit(token, true);
        } else {
            host.quit();
        }
    }

    fn held_generation(&self, generation: u64) -> Option<u64> {
        (generation != self.dir_taken
            && self.holds_order()
            && self.sidebar_open
            && self.window_active
            && !self.filter_dirty
            && !self.hub_rows.waits)
            .then_some(generation)
    }

    /// A scroll can expose stale rows without a directory wake. Ask with
    /// the new layout, after paint, without scheduling a frame to poll it.
    fn request_held(&mut self, generation: Option<u64>) {
        if let Some(generation) = generation {
            self.sidebar.request_held(
                generation,
                self.wiring.directory(),
                self.wiring.hub(),
                &self.cx.waker,
            );
        }
    }

    fn retry_reconnected_thumbnails(&mut self) {
        use ev_live::MachineStatus::{Connected, Lost};

        let directory = self.wiring.directory();
        let generation = directory.generation();
        let (seen, previous) = &mut self.thumbnail_directory;
        if *seen == generation {
            return;
        }
        *seen = generation;
        let next = directory.load();
        if !Arc::ptr_eq(&next.machines, previous) {
            for machine in &*next.machines {
                if machine.status == Connected
                    && previous
                        .iter()
                        .any(|old| old.name == machine.name && matches!(old.status, Lost(_)))
                {
                    self.pictures.retry_thumbnails(&machine.name);
                }
            }
            *previous = Arc::clone(&next.machines);
        }
        self.wiring.hub().retire(next);
    }

    fn directory_wants_frame(&mut self) -> bool {
        let generation = self.wiring.directory().generation();
        let held = self.held_generation(generation);
        let changed = self.sidebar.take_held(held);
        if held.is_some() {
            self.request_held(held);
            return changed;
        }
        if generation == self.dir_taken || generation == self.dir_checked {
            return false;
        }
        self.dir_checked = generation;
        if self.sidebar_open {
            return true;
        }
        // hidden: only what the status bar shows can matter
        let next = self.wiring.directory().load();
        let changed = !same_status(self.sidebar.snapshot(), &next);
        self.wiring.hub().retire(next);
        changed
    }

    /// The open palette follows the directory between frames and asks
    /// for a frame only when what it draws changed: the worker answers
    /// each generation, and most answers draw the same rows. While the
    /// sidebar holds its order the palette waits for the frame that
    /// takes the directory, so it never runs ahead of the sidebar's copy.
    fn palette_wants_frame(&mut self) -> bool {
        let held = self.holds_order();
        let Some(palette) = &mut self.palette else {
            return false;
        };
        let generation = self.wiring.directory().generation();
        if !held && generation != self.palette_dir {
            self.palette_dir = generation;
            let next = self.wiring.directory().load();
            // the sync and the poll are one step: a small corpus is
            // ranked and taken inside the sync
            let changed = palette.follow(Some(&next));
            self.wiring.hub().retire(next);
            return changed;
        }
        palette.poll()
    }

    fn requests_want_frame(&mut self) -> bool {
        let generation = self.wiring.requests().generation();
        if generation == self.requests_seen || generation == self.requests_checked {
            return false;
        }
        self.requests_checked = generation;
        let next = self.wiring.requests().load();
        self.details_saves
            .iter()
            .any(|save| next.fate(&save.key, save.request) != Fate::Waiting)
            || self
                .views
                .file_iter()
                .any(|tab| tab.host.adapter().claim_ready(&next))
            || self
                .tabs
                .iter()
                .any(|tab| tab.data.composer.held_answered(&next, &tab.key))
            // every pane on screen, not only the one with the keyboard
            || self.tabs.iter().any(|tab| {
                self.resource_visible(crate::panes::Resource::Session(tab.serial))
                    // a send waits for acceptance, which can leave the
                    // compared session facts the same
                    && (tab.data.composer.awaits()
                        || next.session(&tab.key) != self.requests.session(&tab.key))
            })
    }
}

impl Desk {
    /// Takes the directory the sidebar shows. The hub builds the rows the
    /// filters ask for (`Hub::set_directory_filter`), on its runtime. While
    /// the pointer is over the sidebar the order holds still, except for
    /// what the reader asked for with the filters.
    fn sync_directory(&mut self) {
        let mut asked = std::mem::take(&mut self.filter_dirty);
        if !self
            .hub_rows
            .sent
            .as_ref()
            .is_some_and(|sent| self.filters.sends(sent))
        {
            let filter = self.filters.filter();
            self.wiring.hub().set_directory_filter(filter.clone());
            self.hub_rows.sent = Some(filter);
            self.hub_rows.waits = true;
            // the snapshot with the new rows is another generation
            self.dir_taken = u64::MAX;
        }
        // the rows for the filter the reader asked for arrive later, on
        // the hub's runtime: they are taken even while the order holds
        let generation = self.wiring.directory().generation();
        asked |= self.hub_rows.waits;
        if generation != self.dir_taken && (asked || !self.holds_order()) {
            let next = self.wiring.directory().load();
            self.dir_taken = generation;
            self.hub_rows.waits = !self
                .hub_rows
                .sent
                .as_ref()
                .is_some_and(|sent| *sent == *next.filter);
            self.texts.update(&next);
            if !Arc::ptr_eq(&next.machines, &self.sidebar.snapshot().machines) {
                self.side_machines = machine_choices(&next);
                self.notices.follow(self.wiring.hub(), &next.machines);
            }
            self.sidebar.apply(next, generation, self.wiring.hub());
        }
        // Mail can take the wake instead of directory_wants_frame.
        let held = self.held_generation(self.wiring.directory().generation());
        self.sidebar.take_held(held);
        self.request_held(held);
    }

    /// What the reader did in the sidebar's header.
    pub(crate) fn side_outcome(&mut self, out: side::Out) {
        if out.changed {
            // the hub is asked for the new selection, in another frame
            self.filter_dirty = true;
            self.again = true;
        }
        if out.settings {
            self.set_settings_open(true);
            self.tabs_changed();
        }
        if out.new_assistant {
            self.new_named_assistant();
        }
        if out.archive {
            self.open_archives();
        }
        let paged = out.machine_page.is_some();
        if let Some(machine) = out.machine_page {
            self.open_machine_page(&machine);
        }
        if out.new {
            self.open_home();
        }
        if let Some(at) = out.assistant {
            self.open_assistant(at);
        }
        if out.closed {
            // the field took the keyboard with it
            self.focus_selected();
        }
        if out.changed || out.archive || out.settings || out.new || out.closed || paged {
            self.again = true;
        }
    }

    /// Applies what the reader did in the toolbar.
    pub(crate) fn apply_toolbar_acts(&mut self) {
        let acts = std::mem::take(&mut self.toolbar_acts);
        for act in &acts {
            match act {
                Act::Back => self.go_back(),
                Act::Forward => self.go_forward(),
                Act::ToggleSidebar => self.toggle_sidebar(),
                Act::ToggleInbox => self.toggle_inbox(),
            }
        }
        self.toolbar_acts = acts;
        self.toolbar_acts.clear();
    }

    /// The name of the machine, when there is just one.
    pub(crate) fn only_machine(&self) -> Option<Arc<str>> {
        match &*self.sidebar.snapshot().machines {
            [one] => Some(Arc::clone(&one.name)),
            _ => None,
        }
    }

    /// A press on the toolbar's own background moves the window, and a
    /// double click on it zooms, as on a title bar. The toolbar's controls
    /// take their presses before they get here.
    pub(crate) fn press_on_bar(cx: &mut EventCx, p: &ev_host::Pointer) {
        let primary = matches!(p.button, Some(ev_host::Button::Left) | None);
        if p.kind != ev_host::PointerKind::Down || !primary || p.position.1 >= height::STRIP {
            return;
        }
        if let Some(window) = cx.native_window() {
            if p.clicks >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_drag();
            }
        }
    }
}

/// What the application asked the hub for in the sidebar's rows.
#[derive(Default)]
pub(crate) struct HubRows {
    /// The filter the rows follow, as last sent; none until the first
    /// frame, and again after the world restarts.
    pub(crate) sent: Option<ev_live::Filter>,
    /// The rows of the filter last sent have not arrived.
    pub(crate) waits: bool,
}

/// The machines the filter menu lists: by name, "offline" beside those
/// out of reach.
fn machine_choices(snap: &DirectorySnap) -> Vec<Choice> {
    let mut machines: Vec<Choice> = snap
        .machines
        .iter()
        .map(|m| {
            let name = m.name.to_string();
            let label = match m.status {
                ev_live::MachineStatus::Lost(_) => format!("{name} \u{b7} offline"),
                ev_live::MachineStatus::Connected => name.clone(),
            };
            (name, label)
        })
        .collect();
    machines.sort_by(|a, b| a.0.cmp(&b.0));
    machines
}

impl Desk {
    fn focus_changed(&mut self, cx: &mut EventCx, active: bool) {
        // a window the reader left holds nothing still: its sidebar takes
        // the directory as it is, and a revealed key is hidden again.
        self.window_active = active;
        if !active {
            self.settings.providers.reveal = false;
            self.settings.shortcuts.recording = None;
        }
        cx.request_frame();
    }

    pub(crate) fn begin_quit(&mut self, host: &mut dyn ev_host::Host, native: Option<u64>) {
        if native.is_some() {
            self.native_quit = native;
        }
        if self.quit_requested {
            self.drive_quit(host);
            return;
        }
        if self.system_quit.is_none() {
            self.quit_serial = self.quit_serial.checked_add(1).expect("quit serial");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            self.system_quit = Some((self.quit_serial, deadline));
            let wake = host.quit_waker();
            std::thread::spawn(move || {
                std::thread::sleep(deadline.saturating_duration_since(std::time::Instant::now()));
                wake.wake();
            });
        }
        host.quit_waker().wake();
    }

    fn refuse_quit(&mut self, host: &mut dyn ev_host::Host) {
        self.system_quit = None;
        if let Some(token) = self.native_quit.take() {
            host.resolve_quit(token, false);
        }
    }

    fn cancel_quit(&mut self, host: &mut dyn ev_host::Host) -> bool {
        self.refuse_quit(host);
        self.notify("Quit cancelled. Your drafts are still open.".to_owned());
        true
    }

    pub(crate) fn remember_for_quit(&mut self) -> bool {
        if !self.remember() {
            return false;
        }
        self.remember_draft();
        self.remember_layout();
        if let Some(persist) = &self.persist {
            persist.files(&self.open_files());
        }
        true
    }

    fn poll_system_quit(&mut self, host: &mut dyn ev_host::Host) -> bool {
        use std::sync::mpsc::TryRecvError;
        if self.system_quit.is_some() && !host.input_drained() {
            host.quit_waker().wake();
            return false;
        }
        if let Some((_, deadline)) = self.system_quit {
            if std::time::Instant::now() >= deadline || self.quit_blocked() {
                return self.cancel_quit(host);
            }
            if let Err(error) = self.capture_home_for_quit() {
                self.refuse_quit(host);
                self.notify(format!("Home draft not saved: {error}"));
                return true;
            }
            if !self.remember_for_quit() {
                let wake = host.quit_waker();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(16));
                    wake.wake();
                });
                return false;
            }
        }
        let completed = self.quit_save.as_ref().map(|(_, rx)| rx.try_recv());
        let completed = match completed {
            Some(Err(TryRecvError::Empty)) | None => None,
            Some(result) => self.quit_save.take().map(|(token, _)| (token, result)),
        };
        let Some((token, deadline)) = self.system_quit else {
            return false;
        };
        if let Some(persist) = &self.persist {
            if self.quit_save.is_some() {
                return false;
            }
            match completed {
                Some((id, Ok((generation, result))))
                    if id == token && generation == persist.generation() =>
                {
                    if let Err(error) = result {
                        let blocked = persist.blocks_exit(&error);
                        self.notify(format!("Could not save workspace state: {error}"));
                        if blocked {
                            self.refuse_quit(host);
                            return true;
                        }
                    }
                }
                Some((id, Err(_))) if id == token => {
                    self.refuse_quit(host);
                    self.notify(
                        "Workspace save worker stopped. Your drafts are still open.".to_owned(),
                    );
                    return true;
                }
                _ => {
                    let handle = persist.flush_handle();
                    let wake = host.quit_waker();
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.quit_save = Some((token, rx));
                    std::thread::spawn(move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            handle.flush_generation()
                        }));
                        if let Ok(result) = result {
                            let _ = tx.send(result);
                        }
                        drop(tx);
                        wake.wake();
                    });
                    return false;
                }
            }
        }
        // Snapshotting and receiving the receipt can cross the deadline.
        if std::time::Instant::now() >= deadline {
            return self.cancel_quit(host);
        }
        self.system_quit = None;
        if let Some(persist) = self.persist.take() {
            persist.retire_saved();
        }
        let deadline = host.now() + Duration::from_secs(2);
        self.finish_shutdown();
        self.quit_requested = true;
        self.quit_deadline = Some(deadline);
        if self.voice.releasing() {
            host.set_timer(deadline, VOICE_QUIT_TIMER);
        }
        self.drive_quit(host);
        true
    }
}

const VOICE_QUIT_TIMER: u64 = 0x6576_7175_6974;

impl App for Desk {
    fn drain_input_before_wake(&self) -> bool {
        self.system_quit.is_some() || (self.local.is_some() && self.inbox.waiting())
    }

    fn host_wake(&mut self, host: &mut dyn ev_host::Host) -> bool {
        if self.quit_requested {
            self.drive_quit(host);
            return false;
        }
        let frame = self.wake();
        // asked from the menu bar, maybe with no window to draw a frame
        if std::mem::take(&mut self.local_quit) {
            self.begin_quit(host, None);
        }
        self.poll_system_quit(host) || frame
    }

    fn place_native_browsers(&mut self, cx: &mut EventCx) {
        self.place_browser_views(cx);
    }

    fn after_build(&mut self, cx: &mut EventCx) {
        self.reach_host(cx);
        #[cfg(target_os = "macos")]
        {
            self.workbench.list_wheels.clear();
            if self.panel.is_none()
                && let Some(window) = cx.native_window()
            {
                window.set_frame_lead(Some(self.transcript_frame_lead()));
            }
        }
        #[cfg(all(target_os = "macos", feature = "perf"))]
        if let Some(script) = &mut self.script {
            script.after_build(cx);
        }
    }

    fn build(&mut self, ui: &mut Ui) {
        self.labels_mail_remaining = 32;
        #[cfg(feature = "probe")]
        {
            self.labels_mail_pumps.last_frame = 0;
        }
        let sample = self.measuring.then(|| self.meter.sample(ui)).flatten();
        if let Some(mut script) = self.script.take() {
            script.frame(self, ui, sample.as_ref());
            self.script = Some(script);
        }
        if let Some(dark) = self.switch_to.take() {
            self.set_dark(ui, dark);
        }
        self.reconcile_expansion();
        self.observe_expansion();
        self.canvas_owned = self.canvas.is_some();
        // A cancel already delivered to the modal wins over queued upload
        // mail, which the underlay drains below.
        self.reconcile_canvas(ui);
        self.sync_voice();
        let blocked = self.expansion.begin_build();
        self.home_semantics.begin();
        if let Some(recovery) = &mut self.pull_recovery {
            if recovery.take_opened() {
                ui.without_input_replaying_edits(|ui| self.build_underlay(ui));
            } else {
                ui.without_focus_requests(|ui| self.build_underlay(ui));
            }
        } else if self.expansion.take_preview_opened() {
            ui.without_input_replaying_edits(|ui| self.build_underlay(ui));
        } else if blocked {
            let controls = self.preview_frame.press_controls();
            ui.without_input_preserving_press(&controls, |ui| self.build_underlay(ui));
        } else if self.canvas.is_some() {
            ui.without_focus_requests(|ui| self.build_underlay(ui));
        } else {
            self.build_underlay(ui);
        }
        self.declare_preview(ui);
        self.declare_expansion(ui);
        self.declare_canvas(ui);
        self.declare_pull_recovery(ui);
        self.finish_shell_copy(ui);
        self.finish_transcript_reads();
        #[cfg(target_os = "macos")]
        {
            self.expire_transcript_scroll(*ui.frame_time());
            self.sync_voice_menu();
        }
        if std::mem::take(&mut self.again) {
            ui.request_frame();
        }
    }

    fn logical_layout(&mut self, cx: &mut ev_ui::LogicalLayoutCx<'_>) {
        if !self
            .gallery
            .as_mut()
            .is_some_and(|gallery| gallery.logical_layout(cx))
        {
            self.layout_review(cx);
        }
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        self.paint_surfaces(cx);
        self.home_semantics.end(cx);
        self.request_held(self.held_generation(self.wiring.directory().generation()));
        self.paint_machine_charts(cx);
        self.check_settings_edge(cx);
        self.paint_pane_drag(cx);
        self.paint_workbench(cx);
        self.measure_panel(cx);
        #[cfg(feature = "probe")]
        self.trace_paint();
    }

    fn paint_float(&mut self, cx: &mut PaintCx, float: Id) {
        self.paint_preview(cx, float);
        self.paint_expansion(cx, float);
        if let Some(canvas) = &mut self.canvas {
            canvas.paint(cx, float, &self.cx, self.pictures.store());
        }
        for marks in self.float_marks.of(float) {
            self.icons.paint(cx, marks);
        }
    }

    fn wake(&mut self) -> bool {
        self.wiring.take_wake();
        let voice_changed = self.wake_voice();
        let expanded = self.observe_expansion();
        let canvas_image = self.canvas.as_mut().is_some_and(|canvas| {
            let photo = canvas.sync_photo(&self.pictures, self.wiring.hub());
            canvas.sync_settled() || photo
        });
        #[cfg(feature = "probe")]
        {
            self.labels_mail_pumps.last_wake = 0;
        }
        let mut labels = false;
        let mut ordinary = false;
        let mut bounded = true;
        for _ in 0..32 {
            match self.inbox.pop_front_label() {
                crate::wiring::LabelFront::Hint(hint) => {
                    labels |= hint.dispatch();
                    #[cfg(feature = "probe")]
                    {
                        self.labels_mail_pumps.wake += 1;
                        self.labels_mail_pumps.last_wake += 1;
                        self.labels_mail_pumps.peak_wake = self
                            .labels_mail_pumps
                            .peak_wake
                            .max(self.labels_mail_pumps.last_wake);
                    }
                }
                front
                @ (crate::wiring::LabelFront::Ordinary | crate::wiring::LabelFront::Empty) => {
                    ordinary = matches!(front, crate::wiring::LabelFront::Ordinary);
                    bounded = false;
                    break;
                }
            }
        }
        if bounded {
            match self.inbox.front_is_label() {
                Some(true) => self.cx.waker.wake(),
                Some(false) => ordinary = true,
                None => {}
            }
        }
        // a single host wake may carry both mail and a finished image.
        self.retry_reconnected_thumbnails();
        let pictures = self.pictures_changed();
        if labels || ordinary {
            self.woke = "mail";
            return true;
        }
        // every check runs (each takes what it saw); the first that wants
        // a frame names it in the trace line
        let mut why = None;
        let mut note = |wants: bool, name: &'static str| {
            if wants && why.is_none() {
                why = Some(name);
            }
        };
        note(voice_changed, "voice");
        note(self.again, "changed");
        note(expanded, "expanded-diagram");
        note(canvas_image, "canvas-image");
        note(self.directory_wants_frame(), "directory");
        note(self.notices.stale(), "notices");
        // only Home shows the servers' defaults
        note(
            self.start.is_some()
                && self.wiring.hub().server_defaults().generation() != self.defaults_taken,
            "defaults",
        );
        note(self.requests_want_frame(), "requests");
        note(self.archives_want_frame(), "archives");
        note(self.machine_page_wants_frame(), "machine");
        note(pictures, "pictures");
        note(self.attachment_pixels_changed(), "attachment-pixels");
        note(self.palette_wants_frame(), "palette");
        // rows of the calls the details panel listed came back
        note(
            self.details
                .values()
                .any(crate::chrome::details::Details::answers_waiting),
            "details",
        );
        note(self.file_wants_frame(), "file");
        note(self.views.terms_want_frame(), "terminal");
        note(self.preview_ready(), "preview");
        note(self.timeline_wants_frame(), "timeline");
        note(self.transcript_wants_frame(), "transcript");
        note(self.draft_wants_frame(), "draft");
        for tab in self.tabs.iter() {
            if let Some(why) = self.session_wake(tab) {
                note(true, why);
            }
        }
        if let Some(why) = why {
            self.woke = why;
        }
        why.is_some()
    }

    fn start(&mut self, cx: &mut EventCx) {
        // the menus, the menu bar item and the window's buttons are the main
        // window's
        if self.panel.is_some() {
            return;
        }
        // Quit is a command of the keymap: it can move to another key, and
        // Cmd-Q can run something else.
        cx.host().set_quit_key(false);
        cx.host().set_menus(&self.menu_items());
        #[cfg(target_os = "macos")]
        self.install_voice_menu();
        if let Some(dictation) = &mut self.dictation {
            dictation.start();
            self.load_settings();
        }
        // the window's own set-up (the buttons, the appearance) can leave
        // the first frame unseen on a page with nothing else to draw: one
        // more frame shortly after puts the page on screen
        let soon = cx.now() + Duration::from_millis(300);
        cx.request_frame_at(soon);
        let forced = self.forced;
        if let Some(window) = cx.native_window() {
            window.set_traffic_lights(size::TRAFFIC_LIGHTS);
            // a theme that is forced is the window's too: its buttons
            // and the system's controls follow it
            if let Some(dark) = forced {
                window.set_appearance(if dark {
                    ev_host::Appearance::Dark
                } else {
                    ev_host::Appearance::Light
                });
            }
        }
    }

    fn pre_input(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        #[cfg(target_os = "macos")]
        self.interrupt_transcript_scroll(cx, event);
        // drafts have already been flushed when quit is waiting for voice.
        if self.quit_requested {
            cx.handled();
            return;
        }
        if let Some(recovery) = &self.pull_recovery
            && crate::review::recovery::interactive(event)
        {
            if !recovery.owns(cx.geometry(), target) {
                cx.handled();
            }
            return;
        }
        if self.expansion_modal_input(cx, target, event) || self.canvas_input(cx, target, event) {
            return;
        }
        #[cfg(target_os = "macos")]
        if self.control_feed_menu(cx, target, event) {
            return;
        }
        if self.preview_click_input(cx, event)
            || self.feed_pan_input(cx, target, event)
            || self.diagram_key_input(cx, target, event)
        {
            return;
        }
        if self.browser_address_shortcut(cx, target, event) || self.browser_tab_input(cx, event) {
            return;
        }
        self.pane_drag_input(cx, target, event);
        self.workbench_input(cx, target, event);
        self.pane_input(cx, target, event);
        self.expansion_input(cx, target, event);
        self.files_input(cx, target, event);
    }

    #[cfg(feature = "linux-preview")]
    fn pointer_gesture_canceled(&mut self, cx: &mut EventCx) {
        let expansion = self.expansion.cancel_primary();
        let tab_drag = self.tab_drag.take().is_some();
        let canvas = self
            .canvas
            .as_mut()
            .is_some_and(super::canvas::Canvas::cancel_gesture);
        if expansion || tab_drag || canvas {
            cx.request_frame();
        }
    }

    #[allow(clippy::too_many_lines)] // an arm for each event
    fn event(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        if self.quit_requested {
            self.drive_quit(cx.host());
            cx.handled();
            return;
        }
        if self.pull_recovery.is_some() && crate::review::recovery::interactive(event) {
            return; // the modal, not app shortcuts or pane controls, owns these events
        }
        if self.expansion_owns_event(event) || self.canvas_owns_event(event) {
            cx.handled();
            return;
        }
        self.reach_host(cx);
        match event {
            Event::Browser(event) => self.browser_event(cx, event),
            Event::Semantic { key, action } => {
                // Home applies it in its next frame, as its own controls;
                // a locked Home takes none, rather than one later
                if self
                    .start
                    .as_ref()
                    .is_some_and(crate::start::Start::home_takes_reader)
                {
                    self.home_semantics.asked(*key, *action);
                    cx.request_frame();
                }
            }
            Event::Appearance(appearance) => {
                let dark = *appearance == ev_host::Appearance::Dark;
                if self.forced.is_none() && dark != self.dark {
                    // the next build swaps the palette and nothing else
                    self.switch_to = Some(dark);
                }
            }
            Event::Focus(active) => self.focus_changed(cx, *active),
            // Let the toolkit route keys to the active assistant modal.
            Event::Key(_) if self.named_assistants.dialog_open() => {}
            Event::Key(key) => {
                let focus = Focus {
                    composer: false,
                    terminal: self.terms().grid_focused(),
                };
                if self.settings_takes_key(key) {
                    cx.request_frame();
                } else if let Some(action) = self.keys.action(key, focus) {
                    let geometry = cx.geometry();
                    let stale_search = action == Action::Search
                        && !self.covered()
                        && !self.expansion.blocked()
                        && (target.is_some_and(|id| geometry.get(id).is_none())
                            || self
                                .pane_in(geometry, target)
                                .is_some_and(|pane| pane != self.panes.command())
                            || self
                                .resource_in(geometry, target)
                                .is_some_and(|origin| Some(origin) != self.command_resource()));
                    if !stale_search {
                        self.run(action);
                    }
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && self.tab_menu.is_some()
                {
                    self.tab_menu = None;
                    cx.request_frame();
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && self.notices.open
                {
                    self.close_inbox();
                    cx.request_frame();
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && self.view_menu.is_some()
                {
                    self.view_menu = None;
                    cx.request_frame();
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && (self.row_menu.is_some() || self.link_menu.is_some())
                {
                    self.row_menu = None;
                    if let Some(menu) = self.link_menu.take() {
                        self.restore_to = Some(menu.back);
                        self.restore_focus = true;
                    }
                    cx.request_frame();
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && self.filters.menu.is_some()
                {
                    self.filters.menu = None;
                    cx.request_frame();
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && self.archives.is_some()
                {
                    self.archives_escape();
                    cx.request_frame();
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && self.settings_open
                {
                    self.settings_escape();
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && self.home_shown
                {
                    // the page closes; the conversation used last shows
                    self.close_start();
                    cx.request_frame();
                } else {
                    self.panel_key(key);
                }
            }
            Event::Pointer(p) if self.panel.is_some() => self.panel_press(p, target),
            Event::Pointer(p) => Self::press_on_bar(cx, p),
            Event::CloseRequested => self.close_window(cx),
            Event::FilesDropped { position, paths } => {
                self.files_dropped(cx.geometry(), target, *position, paths);
                cx.request_frame();
            }
            _ => {}
        }
        // what a key asked of the host (minimize) goes out now
        self.reach_host(cx);
    }

    fn command(&mut self, cx: &mut EventCx, command: Command) {
        if self.quit_requested {
            if self.quit_deadline.is_some()
                && matches!(command, Command::QuitRequested)
                && let Some(token) = cx.host().defer_quit()
            {
                self.native_quit = Some(token);
            }
            self.drive_quit(cx.host());
            return;
        }
        #[cfg(all(target_os = "macos", feature = "perf"))]
        if matches!(
            command,
            Command::Timer(ev_ui::selection_measure::DRAIN_TIMER)
        ) {
            if let Some(mut script) = self.script.take() {
                script.drain(self, cx);
                self.script = Some(script);
            }
            return;
        }
        match command {
            Command::Menu(id) => {
                if let Some(action) = Action::from_menu(id)
                    && (self.canvas.is_none() || matches!(action, Action::Quit))
                    && (self.pull_recovery.is_none() || matches!(action, Action::Quit))
                {
                    self.run(action);
                }
            }
            // a system quit (Cmd-Q from the application menu, the Dock, a
            // logout): the records are written first, then the host is
            // told yes, which ends the process from inside AppKit
            Command::QuitRequested => {
                if !self.quit_blocked() {
                    let token = cx.host().defer_quit();
                    self.begin_quit(cx.host(), token);
                }
            }
            Command::Reopen => {
                let id = cx.window();
                cx.host().activate_window(id);
            }
            Command::OpenUrls(_) | Command::Timer(_) => {}
        }
        self.reach_host(cx);
    }

    fn captured(&mut self, tag: u64, capture: &Capture) {
        if let Some(sink) = &mut self.sink {
            sink(tag, capture);
        }
    }
}
