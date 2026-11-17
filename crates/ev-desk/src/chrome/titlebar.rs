//! The tab strip: the one row at the top of the content column, 36
//! points tall, on the page's own ground. It replaces the title bar: the
//! sidebar's toggle (while the sidebar is hidden), the tabs and the view
//! menu's "+" are all it holds, and its empty space is the window's drag
//! region.
//!
//! A tab is a pill 28 points tall with a 6-point corner. It leads with a
//! 6-point status dot (a conversation, or a file with unsaved edits) or a
//! 16-point icon of its kind (a view), then its label in the `ui` role and
//! a 20-point close button that shows on the pointer's tab and on the
//! selected one, with its room kept. A tab is as wide as its label, 112 (the
//! selected one 160) to 200 points; they shrink together to those widths
//! and below them the strip scrolls. The
//! selected tab has the `fill_2` tone and nothing else: no underline.
//!
//! There is no line under the strip at rest: a hairline shows only while
//! content sits under it ([`Facts::edge`]).
//! Clipped tabs fade into the strip's ground at the scroller's edges.
//!
//! The strip only reports what the user did ([`TabAction`]); the
//! application decides what it means.

use std::hash::{Hash, Hasher};

use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_draw::text::{ShapedGlyph, Shaper, StyleRun};
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Role, Sizing, Style, Ui};
use rustc_hash::{FxHashMap, FxHasher};

use super::controls::{IconButton, icon_button};
use super::viewmenu;
use crate::feed::FeedTab;
use crate::icons::{Icon, Mark};
use crate::panes::{Pane, PaneId, Resource};
use crate::tabs::Tabs;
use crate::theme::{Styles, height, icon, radius, role, slots, space};
use crate::views::{Body, Views};

/// What the user did in the strip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TabAction {
    /// Show this stable resource.
    Activate(Resource),
    /// Close this stable resource after its normal close guard.
    Close(Resource),
    /// Show or hide the sidebar.
    ToggleSidebar,
    /// Open or close the view menu.
    ViewMenu(PaneId),
    /// A right click on the tab at this place of the strip: its menu.
    Context(Resource),
}

/// The view menu's button: whether a view can be opened now, and the
/// menu's rows while it is open. The window declares the popup after all
/// pane content, using the button's namespace for its anchor.
pub struct MenuButton<'a> {
    pub enabled: bool,
    pub items: Option<&'a [viewmenu::Item]>,
}

/// What the strip shows besides the tabs.
#[allow(clippy::struct_excessive_bools)] // independent strip presentation facts
pub struct Facts<'a> {
    /// The sidebar shows: the strip does not have to leave room for the
    /// traffic lights and carry the sidebar's toggle.
    pub sidebar_open: bool,
    pub leading: f32,
    pub focused: bool,
    /// A page covers the conversation (Home, Settings, the empty page):
    /// no tab is selected.
    pub covered: bool,
    /// Content sits under the strip: the hairline shows.
    pub edge: bool,
    pub menu: MenuButton<'a>,
}

/// How wide the labels of the tabs are, measured once for each text.
#[derive(Default)]
pub struct Widths {
    cache: FxHashMap<u64, f32>,
}

/// More labels than this are forgotten and measured again.
const REMEMBERED: usize = 512;

impl Widths {
    /// The width of `label` set in `style`.
    fn of(&mut self, shaper: &dyn Shaper, style: ev_draw::text::TextStyle, label: &str) -> f32 {
        let mut hasher = FxHasher::default();
        label.hash(&mut hasher);
        let key = hasher.finish();
        if let Some(width) = self.cache.get(&key) {
            return *width;
        }
        if self.cache.len() >= REMEMBERED {
            self.cache.clear();
        }
        let mut glyphs: Vec<ShapedGlyph> = Vec::new();
        let runs = [StyleRun {
            len: u32::try_from(label.len()).unwrap_or(u32::MAX),
            style,
        }];
        shaper.shape(label, &runs, &mut glyphs);
        let width = glyphs.iter().map(|g| g.advance).sum::<f32>().ceil();
        self.cache.insert(key, width);
        width
    }
}

/// What leads a tab's label: nothing, a 6-point status dot or the icon of
/// a view's kind.
#[derive(Copy, Clone)]
enum Lead {
    None,
    Dot(u8),
    Icon(Icon),
}

impl Lead {
    /// The room the lead takes with the gap after it.
    fn room(self) -> f32 {
        match self {
            Lead::None => 0.0,
            Lead::Dot(_) => DOT + space::S8,
            Lead::Icon(_) => icon::ROW + space::S8,
        }
    }
}

/// What one tab of the strip shows and reports.
struct One<'a> {
    id: Id,
    label: &'a str,
    lead: Lead,
    selected: bool,
    activate: TabAction,
    close: TabAction,
    entry: Resource,
    /// The end of the name matters (a file): cut in the middle.
    middle: bool,
    /// The lines added and removed, after the label when the tab has room
    /// (a Changes tab).
    counts: Option<(&'a str, &'a str)>,
}

/// The stable local tab id and borrowed caption used by a drag.
pub(crate) fn drag_tab<'a>(
    tabs: &'a Tabs<FeedTab>,
    views: &'a Views,
    resource: Resource,
) -> Option<(Id, &'a str)> {
    one_of(tabs, views, resource, None).map(|tab| (tab.id, tab.label))
}

/// The side of a status dot.
const DOT: f32 = 6.0;
/// The narrowest a tab gets before the strip scrolls, and the widest.
const MIN_TAB: f32 = 112.0;
/// The least width of the selected tab, which keeps its label and its
/// close button.
const MIN_SELECTED: f32 = 160.0;
/// Below this width an unselected tab keeps no room for its close
/// button: it shows on the pointer's tab, over the label's end.
const CLOSE_ROOM: f32 = 140.0;
const MAX_TAB: f32 = 200.0;
/// The room kept at the end of the tabs that no tab covers.
const DRAG: f32 = space::S16;
/// The close button's side.
const CLOSE: f32 = height::INLINE;

/// The place of `entry` in the strip, as a tab to declare.
fn one_of<'a>(
    tabs: &'a Tabs<FeedTab>,
    views: &'a Views,
    entry: Resource,
    selected: Option<Resource>,
) -> Option<One<'a>> {
    match entry {
        Resource::Session(serial) => {
            let tab = tabs.get(tabs.find_serial(serial)?)?;
            Some(One {
                id: Id::new("tab").with(tab.serial),
                label: tab.data.label(),
                lead: match tab.data.dot() {
                    slots::IDLE => Lead::None,
                    dot => Lead::Dot(dot),
                },
                selected: selected == Some(entry),
                activate: TabAction::Activate(entry),
                close: TabAction::Close(entry),
                entry,
                middle: false,
                counts: None,
            })
        }
        Resource::View(serial) => {
            let view = views.get(serial)?;
            let selected = selected == Some(entry);
            Some(match &view.body {
                Body::File(tab) => One {
                    id: Id::new("file-tab").with(serial),
                    label: &tab.label,
                    // unsaved edits take the icon's place: a dot in the
                    // warning tone
                    lead: if tab.dirty() {
                        Lead::Dot(slots::WAITING)
                    } else {
                        Lead::Icon(Icon::FileText)
                    },
                    selected,
                    activate: TabAction::Activate(entry),
                    close: TabAction::Close(entry),
                    entry,
                    middle: true,
                    counts: None,
                },
                Body::Terminal(tab) => One {
                    id: Id::new("term-tab").with(serial),
                    label: tab.label(),
                    lead: Lead::Icon(Icon::Terminal),
                    selected,
                    activate: TabAction::Activate(entry),
                    close: TabAction::Close(entry),
                    entry,
                    middle: false,
                    counts: None,
                },
                Body::Files(_)
                | Body::Details
                | Body::Prompt(_)
                | Body::Changes(_)
                | Body::Timeline(_) => One {
                    id: Id::new("view-tab").with(serial),
                    label: view.label(),
                    lead: Lead::Icon(match &view.body {
                        Body::Files(_) => Icon::Folder,
                        Body::Details => Icon::Info,
                        Body::Changes(_) => Icon::FilePen,
                        Body::Timeline(_) => Icon::ChartGantt,
                        _ => Icon::MessageSquareText,
                    }),
                    selected,
                    activate: TabAction::Activate(entry),
                    close: TabAction::Close(entry),
                    entry,
                    middle: false,
                    counts: match &view.body {
                        Body::Changes(changes) => changes.counts_made(),
                        _ => None,
                    },
                },
            })
        }
    }
}

/// The occupied span of one strip, resolved after layout for the edge fades.
pub struct StripSpan {
    viewport: Id,
    first: Id,
    last: Id,
}

/// Declares the pane's ordered tabs and the view menu's button.
#[allow(clippy::too_many_arguments)] // the pieces of one frame
#[allow(clippy::too_many_lines)] // one declaration of the strip
pub fn strip(
    ui: &mut Ui,
    styles: &Styles,
    (shaper, widths): (&dyn Shaper, &mut Widths),
    tabs: &Tabs<FeedTab>,
    views: &Views,
    pane: &Pane,
    facts: &Facts,
    marks: &mut Vec<Mark>,
    clips: &mut Vec<(usize, usize, Id)>,
    out: &mut Vec<TabAction>,
) -> Option<StripSpan> {
    let t = ui.theme();
    let (background, border) = (t.background, t.border);
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .fill(background)
        .padding(Edges {
            left: if facts.sidebar_open { space::S8 } else { 0.0 },
            right: space::S8,
            top: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .gap(space::S4)
        .align(Align::Start, Align::Center);
    // what is selected: a page covers a conversation and its views
    let selected = (!facts.covered).then(|| pane.selected()).flatten();
    let count = pane.tabs().len();
    let mut span = None;
    ui.container(Id::new("tabs-bar"), &bar, |ui| {
        if facts.leading > 0.0 && !facts.sidebar_open {
            ui.spacer(Sizing::Fixed(facts.leading), Sizing::Fixed(1.0));
        }
        let room = ui.rect(Id::new("tabs")).map(|r| r.w);
        let mut sum = 0.0;
        for entry in pane.tabs().iter().copied() {
            if let Some(one) = one_of(tabs, views, entry, selected) {
                sum += natural(widths, shaper, styles, &one) + GAP;
            }
        }
        let plan = Plan::new(room, count, sum - GAP);
        // where the selected tab lies, known before layout
        let mut left = 0.0;
        let mut lies = None;
        for entry in pane.tabs().iter().copied() {
            let Some(one) = one_of(tabs, views, entry, selected) else {
                continue;
            };
            let width = plan.width(natural(widths, shaper, styles, &one), one.selected);
            if selected == Some(entry) {
                lies = Some((left, width));
                break;
            }
            left += width + GAP;
        }
        reveal(ui, (selected, count, plan.share, facts.focused), lies);
        let (first, scroll) = (marks.len(), ui.scoped(Id::new("tabs")));
        ui.scroll(Id::new("tabs"), &row, |ui| {
            let mut ends = None;
            for entry in pane.tabs().iter().copied() {
                let Some(one) = one_of(tabs, views, entry, selected) else {
                    continue;
                };
                ends.get_or_insert((one.id, one.id)).1 = one.id;
                let width = plan.width(natural(widths, shaper, styles, &one), one.selected);
                one_tab(ui, styles, marks, out, &one, width, facts.focused);
            }
            if let Some((first, last)) = ends {
                span = Some(StripSpan {
                    viewport: scroll,
                    first: ui.scoped(first),
                    last: ui.scoped(last),
                });
            }
        });
        // icons of tabs scrolled out are not drawn: the toolkit does not
        // clip them
        clips.push((first, marks.len(), scroll));
        // never covered by tabs: a place that is always the window's
        ui.spacer(Sizing::Fixed(DRAG), Sizing::Fixed(height::STRIP));
        let plus = IconButton {
            size: (height::CONTROL, height::CONTROL),
            icon: icon::ROW,
            radius: radius::CONTROL,
            on: facts.menu.items.is_some(),
            enabled: facts.menu.enabled,
        };
        if icon_button(
            ui,
            marks,
            Id::new("view-menu"),
            "Open view",
            Icon::Plus,
            plus,
        ) {
            out.push(TabAction::ViewMenu(pane.id()));
        }
    });
    // declared beside the bar, not in it: a node's id is scoped by its
    // parent, so the bar's own rectangle is found from here
    if facts.edge {
        let width = ui.rect(Id::new("tabs-bar")).map_or(0.0, |r| r.w);
        let at = Anchor::Inside {
            id: Id::new("tabs-bar"),
            x: Align::Start,
            y: Align::End,
            offset: ev_draw::geom::Point::new(0.0, -1.0),
        };
        let line = Style::row()
            .size(Sizing::Fixed(width), Sizing::Fixed(1.0))
            .fill(border);
        ui.floating(Id::new("strip-edge"), at, &line, |_| {});
    }
    span
}

/// Fades each edge where actual tab content continues past the clip.
pub(crate) fn paint_fades(cx: &mut PaintCx, spans: &[StripSpan]) {
    for span in spans {
        let (Some(view), Some(first), Some(last)) = (
            cx.rect(span.viewport),
            cx.rect(span.first),
            cx.rect(span.last),
        ) else {
            continue;
        };
        let clip = view.intersect(cx.clip(span.viewport).unwrap_or_default());
        let left = first.x < clip.x;
        let right = last.max().x > clip.max().x;
        // even with both edges clipped, leave the center clear in a narrow pane
        let blur = space::S8.min(clip.w / 4.0);
        if clip.is_empty() || blur < 1.0 || !(left || right) {
            continue;
        }

        // a straight soft shadow is solid half its blur inside its edge
        // and clear one blur outside; keep its other edges out of the clip
        let y = clip.y - blur;
        let h = clip.h + 2.0 * blur;
        let w = 1.5 * blur;
        let fill = Paint::indexed(role::BG);
        let frame = cx.frame();
        let slot = frame.slot(Slot::new(Point::default(), clip, 1.0));
        if left {
            let rect = Rect::new(clip.x - blur, y, w, h);
            frame.over(Instance::shadow(rect, fill, 0.0, blur), slot);
        }
        if right {
            let rect = Rect::new(clip.max().x - blur / 2.0, y, w, h);
            frame.over(Instance::shadow(rect, fill, 0.0, blur), slot);
        }
    }
}

/// How wide the tabs are: each as wide as its label asks (within 112 to
/// 200) while they all fit in the strip; when they do not, none is wider
/// than an even share of it, and below that the strip scrolls.
struct Plan {
    fits: bool,
    share: f32,
}

impl Plan {
    /// `room` is the viewport's width (unknown on the first frame) and
    /// `asked` the width of the tabs at their own sizes with their gaps.
    fn new(room: Option<f32>, count: usize, asked: f32) -> Self {
        #[allow(clippy::cast_precision_loss)] // a dozen tabs
        let n = count.max(1) as f32;
        Plan {
            fits: room.is_none_or(|room| asked <= room),
            share: room.map_or(MAX_TAB, |room| {
                ((room + GAP) / n - GAP).clamp(MIN_TAB, MAX_TAB)
            }),
        }
    }

    fn width(&self, natural: f32, selected: bool) -> f32 {
        if self.fits {
            natural
        } else {
            natural.min(self.share).max(least(selected))
        }
    }
}

/// The gap between tabs.
const GAP: f32 = space::S4;

/// The least width of a tab: the selected one is wider.
fn least(selected: bool) -> f32 {
    if selected { MIN_SELECTED } else { MIN_TAB }
}

/// The width a tab asks for.
fn natural(widths: &mut Widths, shaper: &dyn Shaper, styles: &Styles, one: &One) -> f32 {
    let mut label = widths.of(shaper, styles.control, one.label);
    if let Some((added, removed)) = one.counts {
        // a count of zero is empty: neither it nor its gap takes room
        label += space::S8 + widths.of(shaper, styles.control, added);
        if !added.is_empty() && !removed.is_empty() {
            label += space::S4;
        }
        label += widths.of(shaper, styles.control, removed);
    }
    (space::S8 + one.lead.room() + label + space::S8 + CLOSE + space::S8)
        .clamp(least(one.selected), MAX_TAB)
}

/// Scrolls the strip so that the selected tab, which lies at `(left,
/// width)` in the row, is inside the column, when the selection, the count
/// or the widths changed since the last frame.
fn reveal(ui: &mut Ui, seen: (Option<Resource>, usize, f32, bool), lies: Option<(f32, f32)>) {
    type Seen = ((Option<Resource>, usize, u32, u32, u32), bool);
    // the width of the viewport comes from the frame before: wait for one
    let view = ui.rect(Id::new("tabs"));
    let now: Seen = (
        (
            seen.0,
            seen.1,
            seen.2.to_bits(),
            view.map_or(0, |v| v.w.to_bits()),
            lies.map_or(0, |(left, _)| left.to_bits()),
        ),
        seen.3,
    );
    let prior = *ui.state::<Seen>(Id::new("revealed"));
    if prior == now {
        return;
    }
    if prior.0 == now.0 && !now.1 {
        *ui.state::<Seen>(Id::new("revealed")) = now;
        return;
    }
    let (Some((left, width)), Some(view)) = (lies, view) else {
        if lies.is_some() {
            ui.request_frame();
        } else {
            *ui.state::<Seen>(Id::new("revealed")) = now;
        }
        return;
    };
    let right = left + width;
    let offset = ui.scroll_offset_of(Id::new("tabs"));
    let target = if left < offset {
        left
    } else if right > offset + view.w {
        right - view.w
    } else {
        offset
    };
    ui.set_scroll_offset(Id::new("tabs"), target);
    *ui.state::<Seen>(Id::new("revealed")) = now;
}

fn one_tab(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    out: &mut Vec<TabAction>,
    tab: &One,
    width: f32,
    focused: bool,
) {
    let mut style = Style::row()
        .size(Sizing::Fixed(width), Sizing::Fixed(height::CONTROL))
        .padding(Edges::xy(space::S8, 0.0))
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if tab.selected {
        style = style.fill(Paint::indexed(if focused {
            role::FILL_3
        } else {
            role::FILL_2
        }));
    }
    let (selected, lead) = (tab.selected, tab.lead);
    let r = ui.clickable(tab.id, Role::Tab, tab.label, &style, |ui, response| {
        match lead {
            Lead::None => {}
            Lead::Dot(dot) => {
                let mark = Style::row()
                    .size(Sizing::Fixed(DOT), Sizing::Fixed(DOT))
                    .fill(Paint::indexed(dot))
                    .radius(DOT / 2.0);
                ui.container(Id::new("dot"), &mark, |_| {});
            }
            Lead::Icon(kind) => {
                marks.push(Mark {
                    id: ui.scoped(Id::new("kind")),
                    icon: kind,
                    size: icon::ROW,
                    slot: if selected { role::TEXT } else { role::TEXT_2 },
                });
                let glyph = Style::row().size(Sizing::Fixed(icon::ROW), Sizing::Fixed(icon::ROW));
                ui.container(Id::new("kind"), &glyph, |_| {});
            }
        }
        let text = if selected && focused {
            styles.control
        } else {
            styles.control_muted
        };
        let title = Style::row()
            .size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT)
            .gap(space::S4)
            .align(Align::Start, Align::Center);
        // a Changes tab says its totals after its name when it has room
        let counts = tab.counts.filter(|_| width >= MIN_SELECTED);
        ui.container(Id::new("title-box"), &title, |ui| {
            let how = if tab.middle {
                ev_ui::Truncate::Middle
            } else {
                ev_ui::Truncate::End
            };
            if let Some((added, removed)) = counts {
                ui.label(Id::new("title"), tab.label, &text, false);
                ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
                let tint = |slot: u8| ev_draw::text::TextStyle {
                    paint: Paint::indexed(slot),
                    ..styles.control
                };
                // a count of zero is empty and not drawn
                if !added.is_empty() {
                    ui.label(Id::new("added"), added, &tint(slots::RUNNING), false);
                }
                if !removed.is_empty() {
                    ui.label(Id::new("removed"), removed, &tint(slots::FAILED), false);
                }
            } else {
                ui.label_truncating(Id::new("title"), tab.label, &text, how);
            }
        });
        let close = IconButton {
            size: (CLOSE, CLOSE),
            icon: icon::SMALL,
            radius: radius::SMALL,
            on: false,
            enabled: true,
        };
        // shown on the pointer's tab and the selected one; its room is
        // kept on the others
        if response.hovered() || selected {
            if icon_button(ui, marks, Id::new("close"), "Close Tab", Icon::X, close) {
                out.push(tab.close);
            }
        } else if width >= CLOSE_ROOM {
            ui.spacer(Sizing::Fixed(CLOSE), Sizing::Fixed(CLOSE));
        }
    });
    if r.clicked() && !out.contains(&tab.close) {
        out.push(tab.activate);
    }
    if r.middle_clicked() {
        out.push(tab.close);
    }
    if r.secondary_clicked() {
        out.push(TabAction::Context(tab.entry));
    }
}
