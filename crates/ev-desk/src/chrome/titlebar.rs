//! The tab strip: the one row at the top of the content column, 36
//! points tall, on the sidebar's ground. It replaces the title bar: the
//! sidebar's toggle (while the sidebar is hidden), the tabs and the view
//! menu's "+" are all it holds, and its empty space is the window's drag
//! region.
//!
//! A tab is a pill 28 points tall with a 6-point corner. It leads with a
//! 6-point status dot (a conversation, or a file with unsaved edits) or a
//! 16-point icon of its kind (a view), then its label in the `ui` role and
//! a 20-point close button that shows on the pointer's tab and on the
//! selected one. Tabs have equal widths regardless of label or selection.
//! They shrink together to 96 points; below that the strip scrolls. The
//! selected tab has a raised fill in the command pane and a quieter fill
//! in the other panes: no underline.
//!
//! There is no line under the strip at rest: a hairline shows only while
//! content sits under it ([`Facts::edge`]).
//! Clipped tabs fade into the strip's ground at the scroller's edges.
//!
//! The strip only reports what the user did ([`TabAction`]); the
//! application decides what it means.

use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Role, Sizing, Style, Ui};

use super::controls::{IconButton, icon_button};
use super::viewmenu;
use crate::feed::FeedTab;
use crate::icons::{self, Icon, Mark};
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
    pub width: f32,
    pub drag_pointer: Option<Point>,
    pub focused: bool,
    /// How many machines have an assistant: with more than one, the tab of
    /// each says whose it is.
    pub assistants: usize,
    /// A page covers the conversation (Home, Settings, the empty page):
    /// no tab is selected.
    pub covered: bool,
    /// Content sits under the strip: the hairline shows.
    pub edge: bool,
    pub menu: MenuButton<'a>,
}

/// What leads a tab's label: nothing, a 6-point status dot or the icon of
/// a view's kind.
#[derive(Copy, Clone)]
enum Lead {
    None,
    Dot(u8),
    Icon(Icon),
}

/// What one tab of the strip shows and reports.
struct One<'a> {
    id: Id,
    label: &'a str,
    lead: Lead,
    selected: bool,
    entry: Resource,
    /// The end of the name matters (a file): cut in the middle.
    middle: bool,
    /// The machine, after a name that several have.
    aside: &'a str,
}

/// The stable local tab id and borrowed caption used by a drag.
pub(crate) fn drag_tab<'a>(
    tabs: &'a Tabs<FeedTab>,
    views: (&'a Views, &'a crate::pages::Pages),
    resource: Resource,
) -> Option<(Id, &'a str)> {
    one_of(tabs, views, resource, None).map(|tab| (tab.id, tab.label))
}

/// The side of a status dot.
const DOT: f32 = 6.0;
/// The narrowest a tab gets before the strip scrolls, and the widest.
const MIN_TAB: f32 = 120.0;
const MAX_TAB: f32 = 216.0;
/// The room kept at the end of the tabs that no tab covers.
const DRAG: f32 = space::S16;
/// The close button's side.
const CLOSE: f32 = height::INLINE;

/// The place of `entry` in the strip, as a tab to declare.
fn one_of<'a>(
    tabs: &'a Tabs<FeedTab>,
    (views, pages): (&'a Views, &'a crate::pages::Pages),
    entry: Resource,
    selected: Option<Resource>,
) -> Option<One<'a>> {
    match entry {
        Resource::Page(serial) => Some(One {
            id: Id::new("page-tab").with(serial),
            label: pages.title(serial)?,
            lead: Lead::None,
            selected: selected == Some(entry),
            entry,
            middle: false,
            aside: "",
        }),
        Resource::Session(serial) => {
            let tab = tabs.get(tabs.find_serial(serial)?)?;
            Some(One {
                id: Id::new("tab").with(tab.serial),
                label: tab.data.label(),
                lead: match tab.data.dot() {
                    slots::IDLE if tab.data.assistant => Lead::Icon(Icon::Assistant),
                    slots::IDLE => Lead::None,
                    dot => Lead::Dot(dot),
                },
                selected: selected == Some(entry),
                entry,
                middle: false,
                aside: if tab.data.assistant {
                    &tab.key.machine
                } else {
                    ""
                },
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
                    entry,
                    middle: true,
                    aside: "",
                },
                Body::Terminal(tab) => One {
                    id: Id::new("term-tab").with(serial),
                    label: tab.label(),
                    lead: Lead::Icon(Icon::Terminal),
                    selected,
                    entry,
                    middle: false,
                    aside: "",
                },
                Body::Files(_)
                | Body::Preview(_)
                | Body::Details
                | Body::Transcript(_)
                | Body::Review(_)
                | Body::Browser(_)
                | Body::Timeline(_) => One {
                    id: Id::new("view-tab").with(serial),
                    label: view.label(),
                    lead: Lead::Icon(match &view.body {
                        Body::Files(_) => Icon::Folder,
                        Body::Preview(_) => Icon::FileText,
                        Body::Details => Icon::Info,
                        Body::Review(review) if review.is_pull() => Icon::GitPullRequest,
                        Body::Review(_) => Icon::FilePen,
                        Body::Timeline(_) => Icon::ChartGantt,
                        Body::Browser(_) => Icon::Globe,
                        _ => Icon::MessageSquareText,
                    }),
                    selected,
                    entry,
                    middle: false,
                    aside: "",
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
    tabs: &Tabs<FeedTab>,
    views: (&Views, &crate::pages::Pages),
    pane: &Pane,
    facts: &Facts,
    marks: &mut Vec<Mark>,
    clips: &mut Vec<(usize, usize, Id)>,
    out: &mut Vec<TabAction>,
) -> Option<StripSpan> {
    let t = ui.theme();
    let (background, border) = (Paint::indexed(role::BG_SIDE), t.border);
    let left_pad = if facts.sidebar_open { space::S8 } else { 0.0 };
    let room = (facts.width - left_pad - facts.leading - space::S8 - height::CONTROL - DRAG)
        .clamp(0.0, strip_extent(pane.tabs().len()));
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .fill(background)
        .padding(Edges {
            left: left_pad,
            right: space::S8,
            top: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    // what is selected: a page covers a conversation and its views
    let selected = (!facts.covered).then(|| pane.selected()).flatten();
    let count = pane.tabs().len();
    let row = Style::row()
        .size(Sizing::Fixed(room), Sizing::Fixed(height::STRIP))
        .gap(GAP)
        .align(Align::Start, Align::Center);
    let mut span = None;
    ui.container(Id::new("tabs-bar"), &bar, |ui| {
        if facts.leading > 0.0 && !facts.sidebar_open {
            ui.spacer(Sizing::Fixed(facts.leading), Sizing::Fixed(1.0));
        }
        let width = tab_width(room, count);
        let mut left = 0.0;
        let mut lies = None;
        for entry in pane.tabs().iter().copied() {
            if selected == Some(entry) {
                lies = Some((left, width));
                break;
            }
            left += width + GAP;
        }
        reveal(ui, (selected, count, room, facts.focused), lies);
        autoscroll(ui, facts.drag_pointer, count, width);
        let (first, scroll) = (marks.len(), ui.scoped(Id::new("tabs")));
        ui.scroll(Id::new("tabs"), &row, |ui| {
            let mut ends = None;
            for entry in pane.tabs().iter().copied() {
                let Some(mut one) = one_of(tabs, views, entry, selected) else {
                    continue;
                };
                if facts.assistants < 2 {
                    one.aside = "";
                }
                ends.get_or_insert((one.id, one.id)).1 = one.id;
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
        // never covered by tabs: a place that is always the window's
        ui.spacer(Sizing::Fixed(DRAG), Sizing::Fixed(height::STRIP));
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
        let fill = Paint::indexed(role::BG_SIDE);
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

/// The gap between tabs.
const GAP: f32 = space::S4;

#[allow(clippy::cast_precision_loss)] // the number of open tabs
fn strip_extent(count: usize) -> f32 {
    (count as f32 * (MAX_TAB + GAP) - GAP).max(0.0)
}

#[allow(clippy::cast_precision_loss)] // the number of open tabs
fn tab_width(room: f32, count: usize) -> f32 {
    ((room + GAP) / count.max(1) as f32 - GAP).clamp(MIN_TAB, MAX_TAB)
}

/// Scrolls the strip so that the selected tab, which lies at `(left,
/// width)` in the row, is inside the column, when the selection, the count
/// or the widths changed since the last frame.
fn reveal(ui: &mut Ui, seen: (Option<Resource>, usize, f32, bool), lies: Option<(f32, f32)>) {
    type Seen = ((Option<Resource>, usize, u32, u32), bool);
    let now: Seen = (
        (
            seen.0,
            seen.1,
            seen.2.to_bits(),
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
    *ui.state::<Seen>(Id::new("revealed")) = now;
    let Some((left, width)) = lies else {
        return;
    };
    let room = seen.2;
    let right = left + width;
    let offset = ui.scroll_offset_of(Id::new("tabs"));
    let target = if left < offset {
        left
    } else if right > offset + room {
        right - room
    } else {
        offset
    };
    ui.set_scroll_offset(Id::new("tabs"), target);
}

/// Drives the overflow only while an actual tab drag is held at an edge.
fn autoscroll(ui: &mut Ui, pointer: Option<Point>, count: usize, width: f32) {
    const EDGE: f32 = 24.0;
    const SPEED: f32 = 480.0;
    let id = Id::new("tabs");
    let edge = pointer.zip(ui.rect(id)).and_then(|(point, view)| {
        if !view.contains(point) {
            return None;
        }
        let band = EDGE.min(view.w / 3.0);
        if point.x < view.x + band {
            Some((-1.0, view.w))
        } else if point.x > view.max().x - band {
            Some((1.0, view.w))
        } else {
            None
        }
    });
    let now = ui.now();
    let clock = ui.state::<Option<ev_host::Time>>(Id::new("drag-scroll-clock"));
    let last = std::mem::replace(clock, edge.map(|_| now));
    let Some((direction, room)) = edge else {
        return;
    };
    let offset = ui.scroll_offset_of(id);
    #[allow(clippy::cast_precision_loss)] // the number of open tabs
    let limit = (count as f32 * (width + GAP) - GAP - room).max(0.0);
    if (direction < 0.0 && offset <= 0.0) || (direction > 0.0 && offset >= limit) {
        return;
    }
    let seconds = last.map_or(0.0, |last| now.since(last).as_secs_f32().min(0.05));
    ui.set_scroll_offset(id, (offset + direction * seconds * SPEED).clamp(0.0, limit));
    ui.request_frame();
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
            slots::ACTIVE_TAB
        } else {
            role::FILL_2
        }));
    }
    let (selected, lead) = (tab.selected, tab.lead);
    let close_action = TabAction::Close(tab.entry);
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
                icons::declare(
                    ui,
                    marks,
                    Id::new("kind"),
                    kind,
                    icon::ROW,
                    if selected { role::TEXT } else { role::TEXT_2 },
                );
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
        ui.container(Id::new("title-box"), &title, |ui| {
            let how = if tab.middle {
                ev_ui::Truncate::Middle
            } else {
                ev_ui::Truncate::End
            };
            ui.label_truncating(Id::new("title"), tab.label, &text, how);
            if !tab.aside.is_empty() {
                ui.label_truncated(Id::new("aside"), tab.aside, &styles.row_meta);
            }
        });
        let close = IconButton {
            size: (CLOSE, CLOSE),
            icon: icon::SMALL,
            radius: radius::SMALL,
            on: false,
            enabled: true,
        };
        // shown on the pointer's tab and the selected one; on the others
        // its room is the title's
        if (response.hovered() || selected)
            && icon_button(ui, marks, Id::new("close"), "Close Tab", Icon::X, close)
        {
            out.push(close_action);
        }
    });
    if r.clicked() && !out.contains(&close_action) {
        out.push(TabAction::Activate(tab.entry));
    }
    if r.middle_clicked() {
        out.push(close_action);
    }
    if r.secondary_clicked() {
        out.push(TabAction::Context(tab.entry));
    }
}
