//! The icons of the chrome. The old viewer draws Lucide's SVG paths; the
//! new stack has no vector paths, so each icon is rasterized once per
//! device size through `ev-raster`'s SVG rasterizer, kept in the glyph
//! atlas as a coverage mask, and tinted by a palette slot, so a theme
//! switch repaints nothing.
//!
//! A node of the frame carries the icon: the declaration notes a
//! [`Mark`] (the node's id and what to draw), and `paint` draws every
//! mark centered in its node's rectangle, above the toolkit's tree and
//! its hover overlays, below floating layers. A menu that needs an icon
//! therefore declares its node at the top level of the frame.

use ev_draw::atlas::{Atlas, GlyphKey, GlyphSlot};
use ev_draw::chunk::ChunkBuilder;
use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Scale};
use ev_draw::instance::Instance;
use ev_draw::text::FontId;
use ev_live::row::GithubGlyph;
use ev_ui::{Id, PaintCx, Sizing, Style, Ui};

mod github;

/// An icon of the chrome.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Dictation, not Live Voice.
    Mic,
    /// A muted Live Voice microphone.
    MicOff,
    /// The sidebar's toggle.
    PanelLeft,
    /// The right panel's toggle.
    PanelRight,
    /// The notification bell.
    Bell,
    /// The plus of "New".
    Plus,
    Archive,
    Settings,
    /// The search field's magnifier.
    Search,
    /// A menu's chevron; the find bar's next match.
    ChevronDown,
    /// The find bar's previous match.
    ChevronUp,
    /// The step back of a stepper.
    ChevronLeft,
    /// The breadcrumb's separator; a stepper's step on.
    ChevronRight,
    /// Clears a search, closes a tab.
    X,
    /// Marks the chosen item of a menu.
    Check,
    /// Compact mode.
    FoldVertical,
    /// The timeline.
    ChartGantt,
    /// Stop.
    Square,
    /// The empty page's mark.
    MessageSquarePlus,
    /// A shell command.
    Terminal,
    /// A program of tool calls.
    Braces,
    /// A file read.
    FileText,
    /// A file edit.
    FilePen,
    /// A directory listing.
    Folder,
    /// A subagent.
    Users,
    /// A machine.
    Server,
    /// Skills.
    Bookmark,
    /// The browser.
    Globe,
    /// A tool from a plugin server.
    Plug,
    /// Thinking.
    Brain,
    /// A completed step or successful outcome.
    CircleCheck,
    /// A tool without a dedicated glyph.
    Wrench,
    /// A call that runs.
    Loader,
    /// Copies a message.
    Copy,
    /// Forks a conversation.
    GitFork,
    /// The composer's "Draw a canvas".
    Pencil,
    /// The composer's Send.
    ArrowUp,
    /// The turn's progress checklist.
    ListChecks,
    /// A plan step not started.
    Circle,
    /// A scheduled run.
    Clock,
    /// Refreshes the AI summary.
    RefreshCw,
    /// A line of the file list that says something went wrong.
    CircleAlert,
    /// An error notice in the feed.
    TriangleAlert,
    /// A peer message in the feed.
    Mail,
    /// An attachment chip that has no picture yet.
    Image,
    /// A chip's Retry.
    RotateCw,
    /// A view of a session's facts.
    Info,
    /// A view of a turn's prompt.
    MessageSquareText,
    /// A question in the feed.
    MessageSquareHelp,
    /// Back in the tab history.
    ArrowLeft,
    /// Forward in the tab history.
    ArrowRight,
    /// The drawing tool that selects a mark.
    MousePointer2,
    /// The drawing tool that marks an arrow.
    ArrowUpRight,
    /// The drawing tool that marks a line.
    Minus,
    /// The drawing tool that marks an ellipse.
    Ellipse,
    /// Three lines, each shorter: what narrows a list.
    ListFilter,
    /// Three dots: more.
    Ellipsis,
    /// A pen on a page: something new to write.
    SquarePen,
    /// A round face: the assistant.
    Assistant,
    /// An open pull request.
    GitPullRequest,
    /// A draft pull request.
    GitPullRequestDraft,
    /// A closed pull request.
    GitPullRequestClosed,
    /// A merged pull request.
    GitMerge,
    /// A commit.
    GitCommit,
    /// GitHub's unmodified brand mark, drawn beside the action.
    Octocat,
    /// An action glyph in a GitHub tool row.
    Github(GithubGlyph),
    /// Labels.
    Tag,
    /// Copies a link.
    Link,
    /// Opens outside the app.
    ExternalLink,
    /// A failed check or a refused review.
    CircleX,
    /// ev's own mark.
    Waves,
    /// Live Voice.
    Waveform,
}

const SOURCES: [(Icon, &str); 71] = [
    (Icon::Octocat, github::OCTOCAT),
    (Icon::Wrench, include_str!("../assets/icons/wrench.svg")),
    (Icon::Mail, include_str!("../assets/icons/mail.svg")),
    (
        Icon::TriangleAlert,
        include_str!("../assets/icons/triangle-alert.svg"),
    ),
    (
        Icon::MessageSquareHelp,
        include_str!("../assets/icons/message-square-help.svg"),
    ),
    (
        Icon::ListChecks,
        include_str!("../assets/icons/list-checks.svg"),
    ),
    (Icon::Archive, include_str!("../assets/icons/archive.svg")),
    (Icon::Settings, include_str!("../assets/icons/settings.svg")),
    (Icon::Mic, include_str!("../assets/icons/mic.svg")),
    (Icon::MicOff, include_str!("../assets/icons/mic-off.svg")),
    (
        Icon::PanelLeft,
        include_str!("../assets/icons/panel-left.svg"),
    ),
    (
        Icon::PanelRight,
        include_str!("../assets/icons/panel-right.svg"),
    ),
    (Icon::Bell, include_str!("../assets/icons/bell.svg")),
    (Icon::Plus, include_str!("../assets/icons/plus.svg")),
    (Icon::Search, include_str!("../assets/icons/search.svg")),
    (
        Icon::ChevronDown,
        include_str!("../assets/icons/chevron-down.svg"),
    ),
    (
        Icon::ChevronUp,
        include_str!("../assets/icons/chevron-up.svg"),
    ),
    (
        Icon::ChevronLeft,
        include_str!("../assets/icons/chevron-left.svg"),
    ),
    (
        Icon::ChevronRight,
        include_str!("../assets/icons/chevron-right.svg"),
    ),
    (Icon::X, include_str!("../assets/icons/x.svg")),
    (Icon::Check, include_str!("../assets/icons/check.svg")),
    (
        Icon::FoldVertical,
        include_str!("../assets/icons/fold-vertical.svg"),
    ),
    (
        Icon::ChartGantt,
        include_str!("../assets/icons/chart-gantt.svg"),
    ),
    (Icon::Square, include_str!("../assets/icons/square.svg")),
    (
        Icon::MessageSquarePlus,
        include_str!("../assets/icons/message-square-plus.svg"),
    ),
    (Icon::Terminal, include_str!("../assets/icons/terminal.svg")),
    (Icon::Braces, include_str!("../assets/icons/braces.svg")),
    (
        Icon::FileText,
        include_str!("../assets/icons/file-text.svg"),
    ),
    (Icon::FilePen, include_str!("../assets/icons/file-pen.svg")),
    (Icon::Folder, include_str!("../assets/icons/folder.svg")),
    (Icon::Users, include_str!("../assets/icons/users.svg")),
    (Icon::Server, include_str!("../assets/icons/server.svg")),
    (Icon::Bookmark, include_str!("../assets/icons/bookmark.svg")),
    (Icon::Globe, include_str!("../assets/icons/globe.svg")),
    (Icon::Plug, include_str!("../assets/icons/plug.svg")),
    (Icon::Brain, include_str!("../assets/icons/brain.svg")),
    (
        Icon::CircleCheck,
        include_str!("../assets/icons/circle-check.svg"),
    ),
    (Icon::Loader, include_str!("../assets/icons/loader.svg")),
    (Icon::Copy, include_str!("../assets/icons/copy.svg")),
    (Icon::GitFork, include_str!("../assets/icons/git-fork.svg")),
    (Icon::Pencil, include_str!("../assets/icons/pencil.svg")),
    (Icon::ArrowUp, include_str!("../assets/icons/arrow-up.svg")),
    (Icon::Circle, include_str!("../assets/icons/circle.svg")),
    (Icon::Clock, include_str!("../assets/icons/clock.svg")),
    (
        Icon::RefreshCw,
        include_str!("../assets/icons/refresh-cw.svg"),
    ),
    (
        Icon::CircleAlert,
        include_str!("../assets/icons/circle-alert.svg"),
    ),
    (Icon::Image, include_str!("../assets/icons/image.svg")),
    (
        Icon::RotateCw,
        include_str!("../assets/icons/rotate-cw.svg"),
    ),
    (Icon::Info, include_str!("../assets/icons/info.svg")),
    (
        Icon::MessageSquareText,
        include_str!("../assets/icons/message-square-text.svg"),
    ),
    (
        Icon::ArrowLeft,
        include_str!("../assets/icons/arrow-left.svg"),
    ),
    (
        Icon::ArrowRight,
        include_str!("../assets/icons/arrow-right.svg"),
    ),
    (
        Icon::MousePointer2,
        include_str!("../assets/icons/mouse-pointer-2.svg"),
    ),
    (
        Icon::ArrowUpRight,
        include_str!("../assets/icons/arrow-up-right.svg"),
    ),
    (Icon::Minus, include_str!("../assets/icons/minus.svg")),
    (Icon::Ellipse, include_str!("../assets/icons/ellipse.svg")),
    (
        Icon::ListFilter,
        include_str!("../assets/icons/list-filter.svg"),
    ),
    (Icon::Ellipsis, include_str!("../assets/icons/ellipsis.svg")),
    (
        Icon::SquarePen,
        include_str!("../assets/icons/square-pen.svg"),
    ),
    (
        Icon::Assistant,
        include_str!("../assets/icons/assistant.svg"),
    ),
    (
        Icon::GitPullRequest,
        include_str!("../assets/icons/git-pull-request.svg"),
    ),
    (
        Icon::GitPullRequestDraft,
        include_str!("../assets/icons/git-pull-request-draft.svg"),
    ),
    (
        Icon::GitPullRequestClosed,
        include_str!("../assets/icons/git-pull-request-closed.svg"),
    ),
    (
        Icon::GitMerge,
        include_str!("../assets/icons/git-merge.svg"),
    ),
    (
        Icon::GitCommit,
        include_str!("../assets/icons/git-commit-horizontal.svg"),
    ),
    (Icon::Tag, include_str!("../assets/icons/tag.svg")),
    (Icon::Link, include_str!("../assets/icons/link.svg")),
    (
        Icon::ExternalLink,
        include_str!("../assets/icons/external-link.svg"),
    ),
    (Icon::CircleX, include_str!("../assets/icons/circle-x.svg")),
    (Icon::Waves, include_str!("../assets/icons/waves.svg")),
    (Icon::Waveform, include_str!("../assets/icons/waveform.svg")),
];

/// The pseudo font the atlas keys icons by: no text uses it.
const ICON_FONT: FontId = FontId(u16::MAX);

/// An icon to draw in the node `id`, `size` points square, in the palette
/// slot `slot`.
#[derive(Copy, Clone, Debug)]
pub struct Mark {
    /// The node, as `Ui::scoped` names it.
    pub id: Id,
    /// What to draw.
    pub icon: Icon,
    /// The side, in points.
    pub size: f32,
    /// The palette slot of the ink.
    pub slot: u8,
}

/// An icon in a square of its own size, noted for the paint.
pub(crate) fn declare(ui: &mut Ui, marks: &mut Vec<Mark>, id: Id, icon: Icon, size: f32, ink: u8) {
    let at = ui.scoped(id);
    marks.push(Mark {
        id: at,
        icon,
        size,
        slot: ink,
    });
    let style = Style::row().size(Sizing::Fixed(size), Sizing::Fixed(size));
    ui.container(id, &style, |_| {});
}

/// The icons drawn inside floating layers. A float paints above the
/// window's icons, so the icons of its controls are painted into the
/// float's own layer (`App::paint_float`): a float's declaration pushes
/// them into [`FloatMarks::marks`], then [`FloatMarks::seal`] names the
/// float they belong to. Cleared every frame; it keeps its room.
#[derive(Debug, Default)]
pub struct FloatMarks {
    marks: Vec<Mark>,
    /// Each float and where its marks end: a float's marks start where
    /// the one before it ends.
    ends: Vec<(Id, usize)>,
}

impl FloatMarks {
    /// An empty list with room for a few floats.
    pub fn with_capacity(marks: usize) -> Self {
        Self {
            marks: Vec::with_capacity(marks),
            ends: Vec::with_capacity(4),
        }
    }

    /// Forgets the last frame's marks.
    pub fn clear(&mut self) {
        self.marks.clear();
        self.ends.clear();
    }

    /// Where a float's declaration notes its icons.
    pub fn marks(&mut self) -> &mut Vec<Mark> {
        &mut self.marks
    }

    /// The marks noted since the last seal are `float`'s (its id as
    /// `Ui::scoped` names it).
    pub fn seal(&mut self, float: Id) {
        self.ends.push((float, self.marks.len()));
    }

    /// The marks of `float`.
    pub fn of(&self, float: Id) -> impl Iterator<Item = &[Mark]> {
        let mut start = 0;
        self.ends.iter().filter_map(move |&(id, end)| {
            let run = &self.marks[start..end];
            start = end;
            (id == float).then_some(run)
        })
    }
}

/// The atlas slot of `icon` at `px` device pixels: rasterized once per
/// size, on the first ask.
pub fn slot_of(atlas: &Atlas, icon: Icon, px: u32) -> GlyphSlot {
    let (at, svg) = source_of(icon);
    let key = GlyphKey {
        font: ICON_FONT,
        glyph: u32::try_from(at).unwrap_or(0),
        size_q: u16::try_from(px.saturating_mul(4)).unwrap_or(u16::MAX),
        subpixel: 0,
    };
    atlas.glyph(key, &mut |bitmap| {
        // the SVG is parsed on a miss only, and an atlas hit is a lookup
        let Some(raster) = ev_raster::svg::prepare(svg)
            .ok()
            .and_then(|svg| svg.render(px, px).ok())
        else {
            return;
        };
        bitmap.width = u16::try_from(raster.width).unwrap_or(0);
        bitmap.height = u16::try_from(raster.height).unwrap_or(0);
        bitmap.left = 0;
        bitmap.top = 0;
        bitmap.color = false;
        bitmap
            .data
            .extend(raster.rgba.as_chunks::<4>().0.iter().map(|p| p[3]));
    })
}

fn source_of(icon: Icon) -> (usize, &'static str) {
    if let Icon::Github(glyph) = icon {
        let (at, (_, svg)) = github::SOURCES
            .iter()
            .enumerate()
            .find(|(_, (g, _))| *g == glyph)
            .expect("a source for every GitHub glyph");
        return (SOURCES.len() + at, svg);
    }
    let at = SOURCES.iter().position(|(i, _)| *i == icon).unwrap_or(0);
    (at, SOURCES[at].1)
}

// Let the two symbols use 22 of the 24 gutter points without changing
// the row or overlapping either badge ink or the branding mark.
fn github_parts(icon: Icon, at: Point, ink: u8) -> [(Icon, Point, f32, u8); 2] {
    [
        (
            Icon::Octocat,
            Point::new(at.x - 3.0, at.y + 1.0),
            12.0,
            crate::theme::slots::GITHUB_MARK,
        ),
        (icon, Point::new(at.x + 11.0, at.y + 8.0), 8.0, ink),
    ]
}

/// An icon `size` points square with its top-left corner at `at`, in the
/// palette slot `ink`, on whole device pixels, in the chunk under
/// construction.
pub fn put(
    (builder, atlas, scale): (&mut ChunkBuilder, &Atlas, Scale),
    icon: Icon,
    at: Point,
    size: f32,
    ink: u8,
) {
    let scale = scale.0.max(1.0);
    builder.use_atlas(atlas);
    if matches!(icon, Icon::Github(_)) {
        for (part, at, size, ink) in github_parts(icon, at, ink) {
            builder.fore(glyph_at(atlas, part, at, size, scale, ink));
        }
    } else {
        builder.fore(glyph_at(atlas, icon, at, size, scale, ink));
    }
}

fn glyph_at(atlas: &Atlas, icon: Icon, at: Point, size: f32, scale: f32, ink: u8) -> Instance {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let px = (size * scale).round().max(1.0) as u32;
    let glyph = slot_of(atlas, icon, px);
    #[allow(clippy::cast_precision_loss)] // a few dozen pixels
    let edge = px as f32 / scale;
    let x = (at.x * scale).round() / scale;
    let y = (at.y * scale).round() / scale;
    Instance::glyph(Rect::new(x, y, edge, edge), glyph, Paint::indexed(ink))
}

/// The icons of the chrome, drawn through one atlas.
pub struct Icons {
    atlas: Atlas,
}

impl Icons {
    /// Icons that draw through `atlas`.
    pub fn new(atlas: Atlas) -> Self {
        Self { atlas }
    }

    /// The atlas slot of `icon` at `px` device pixels.
    fn slot(&mut self, icon: Icon, px: u32) -> GlyphSlot {
        slot_of(&self.atlas, icon, px)
    }

    /// Draws marks through their inherited clips and any explicit range clip.
    pub fn paint_clipped(
        &mut self,
        cx: &mut PaintCx,
        marks: &[Mark],
        clips: &[(usize, usize, Id)],
    ) {
        let mut last = None;
        for (at, mark) in marks.iter().enumerate() {
            let area = clips
                .iter()
                .find(|(from, to, _)| (*from..*to).contains(&at))
                .map(|&(_, _, area)| area);
            self.paint_mark(cx, mark, area, &mut last);
        }
    }

    /// Draws `icon`, `size` points square, centered in `area`, in the
    /// palette slot `ink`, in the frame slot `at`: for an icon over a
    /// list's row, which has no node of its own.
    pub fn paint_in(
        &mut self,
        cx: &mut PaintCx,
        icon: Icon,
        size: f32,
        area: Rect,
        ink: u8,
        at: ev_draw::frame::SlotId,
    ) {
        let scale = cx.scale().0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let px = (size * scale).round().max(1.0) as u32;
        let glyph = self.slot(icon, px);
        #[allow(clippy::cast_precision_loss)] // a few dozen pixels
        let edge = px as f32 / scale;
        let x = ((area.x + (area.w - edge) / 2.0) * scale).round() / scale;
        let y = ((area.y + (area.h - edge) / 2.0) * scale).round() / scale;
        let instance = Instance::glyph(Rect::new(x, y, edge, edge), glyph, Paint::indexed(ink));
        cx.frame().mid(instance, at);
    }

    /// Draws the marks, each centered in its full node, on whole device pixels.
    pub fn paint(&mut self, cx: &mut PaintCx, marks: &[Mark]) {
        let mut last = None;
        for mark in marks {
            self.paint_mark(cx, mark, None, &mut last);
        }
    }

    fn paint_mark(
        &mut self,
        cx: &mut PaintCx,
        mark: &Mark,
        area: Option<Id>,
        last: &mut Option<(Rect, ev_draw::frame::SlotId)>,
    ) {
        let Some(node) = cx.rect(mark.id) else { return };
        let mut clip = cx.clip(mark.id).unwrap_or_default();
        if let Some(area) = area {
            let Some(rect) = cx.rect(area) else { return };
            clip = clip
                .intersect(rect)
                .intersect(cx.clip(area).unwrap_or_default());
        }
        if clip.is_empty() {
            return;
        }
        let scale = cx.scale().0;
        if matches!(mark.icon, Icon::Github(_)) {
            let at = Point::new(
                node.x + (node.w - mark.size) / 2.0,
                node.y + (node.h - mark.size) / 2.0,
            );
            let slot = mark_slot(cx, clip, last);
            for (icon, at, size, ink) in github_parts(mark.icon, at, mark.slot) {
                let instance = glyph_at(&self.atlas, icon, at, size, scale, ink);
                cx.frame().mid(instance, slot);
            }
            return;
        }
        // the SVG rasterizer limits a raster to twice the icon's own
        // size (24 points): that is far above any size used here
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let px = (mark.size * scale).round().max(1.0) as u32;
        #[allow(clippy::cast_precision_loss)] // a few dozen pixels
        let side = px as f32 / scale;
        let x = ((node.x + (node.w - side) / 2.0) * scale).round() / scale;
        let y = ((node.y + (node.h - side) / 2.0) * scale).round() / scale;
        let bounds = Rect::new(x, y, side, side);
        if bounds.intersect(clip).is_empty() {
            return;
        }
        let glyph = self.slot(mark.icon, px);
        let instance = Instance::glyph(bounds, glyph, Paint::indexed(mark.slot));
        let slot = mark_slot(cx, clip, last);
        cx.frame().mid(instance, slot);
    }
}

fn mark_slot(
    cx: &mut PaintCx,
    clip: Rect,
    last: &mut Option<(Rect, ev_draw::frame::SlotId)>,
) -> ev_draw::frame::SlotId {
    match *last {
        Some((previous, slot)) if previous == clip => slot,
        _ => {
            let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
            *last = Some((clip, slot));
            slot
        }
    }
}

/// Clips the icons a view declared, from `from` up to `end` (the marks
/// declared so far), to its `area`. Called right after the view, so the
/// marks of a pane declared later keep their own clips.
pub(crate) fn clip_view_marks(
    clips: &mut Vec<(usize, usize, ev_ui::Id)>,
    end: usize,
    marks: Option<(usize, ev_ui::Id)>,
) {
    if let Some((from, area)) = marks {
        clips.push((from, end, area));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_parses_and_draws_something() {
        for (icon, source) in SOURCES {
            let svg = ev_raster::svg::prepare(source).expect("a valid SVG");
            let raster = svg.render(26, 26).expect("a raster");
            assert!(
                raster.rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
                "{icon:?} drew nothing"
            );
        }
    }

    #[test]
    fn sources_are_listed_once() {
        for (at, (icon, _)) in SOURCES.iter().enumerate() {
            assert_eq!(source_of(*icon).0, at);
        }
        for (at, (glyph, _)) in github::SOURCES.iter().enumerate() {
            assert_eq!(source_of(Icon::Github(*glyph)).0, SOURCES.len() + at);
        }
    }

    #[test]
    fn github_badges_fit_the_gutter_separately_from_the_mark() {
        use crate::theme::slots;

        for px in [8, 16] {
            let mut masks = std::collections::HashSet::new();
            for &(glyph, source) in github::SOURCES {
                let svg = ev_raster::svg::prepare(source).expect("a valid GitHub SVG");
                let image = svg.render(px, px).expect("native-size badge");
                assert!(
                    image.rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 150),
                    "{glyph:?} at {px}"
                );
                assert!(masks.insert(image.rgba), "duplicate action mask: {glyph:?}");
            }
        }

        let icon = Icon::Github(GithubGlyph::OpenPull);
        let [
            (brand, left, large, brand_ink),
            (badge, right, small, action_ink),
        ] = github_parts(icon, Point::new(4.0, 1.0), slots::FAILED);
        assert_eq!((brand, badge), (Icon::Octocat, icon));
        assert_eq!((brand_ink, action_ink), (slots::GITHUB_MARK, slots::FAILED));
        assert!(left.x >= 0.0 && right.x + small <= 24.0);
        assert!(left.y + large <= 18.0 && right.y + small <= 18.0);
        assert!(left.x + large < right.x && left.y < right.y);
    }
}
