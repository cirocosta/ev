//! The tab strip, as the old viewer draws it: 28 points tall below the
//! toolbar, on the page's own ground, with tabs 200 points wide. The
//! selected tab has the full ink and a muted line under it; a tab under
//! the pointer has a hover fill and a close button.
//!
//! The strip shows whenever a conversation or a view is open, also for
//! a single tab.
//!
//! A click on a tab activates it; the close button and a middle click
//! close it. The title is cut with an ellipsis by the toolkit, to whatever
//! room the tab leaves it. The strip only reports what the user did
//! ([`TabAction`]); the application decides what it means. The sidebar's
//! toggle is in the toolbar, not here.

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::controls::{IconButton, icon_button};
use crate::feed::FeedTab;
use crate::icons::{Icon, Mark};
use crate::tabs::Tabs;
use crate::theme::{Styles, height, icon, radius, size, slots};
use crate::views::{Body, Entry, Views, strip};

/// What the user did in the strip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TabAction {
    /// Show the tab at this index.
    Activate(usize),
    /// Close the tab at this index.
    Close(usize),
    /// Show the file tab with this serial.
    ActivateFile(u64),
    /// Close the file tab with this serial.
    CloseFile(u64),
    /// Show the terminal tab with this serial.
    ActivateTerm(u64),
    /// Close the terminal tab with this serial.
    CloseTerm(u64),
    /// Show the Files, Details or Prompt view with this serial.
    ActivateView(u64),
    /// Close the Files, Details or Prompt view with this serial.
    CloseView(u64),
    /// Show or hide the sidebar.
    ToggleSidebar,
    /// Open or close the view menu.
    ViewMenu,
}

/// The view menu's button: whether its menu is open, and whether a view
/// can be opened now.
pub struct MenuButton<'a> {
    /// Whether a view can be opened now.
    pub enabled: bool,
    /// The menu's rows while it is open. It is declared with the button:
    /// a float names its anchor in the scope of its own declaration.
    pub items: Option<&'a [super::viewmenu::Item]>,
}

/// Declares the strip: each session tab followed by its views.
#[allow(clippy::too_many_arguments)] // the pieces of one frame
#[allow(clippy::too_many_lines)] // one declaration of the strip
pub fn tab_bar(
    ui: &mut Ui,
    styles: &Styles,
    tabs: &Tabs<FeedTab>,
    views: &Views,
    marks: &mut Vec<Mark>,
    clips: &mut Vec<(usize, usize, Id)>,
    out: &mut Vec<TabAction>,
    menu: &MenuButton,
) -> super::viewmenu::Out {
    let mut chosen = super::viewmenu::Out::default();
    let background = ui.theme().background;
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(size::TABS))
        .fill(background)
        .padding(Edges::xy(8.0, 0.0))
        .align(Align::Start, Align::Center);
    // tabs that do not fit scroll within the column, as the old viewer's
    // strip does (`overflow_x_scroll`), and the selected one is kept in
    // view when the selection or the number of tabs changes
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(size::TABS))
        .gap(4.0)
        .align(Align::Start, Align::Center);
    // a view on screen is the selected tab, not the session under it
    let active = tabs.active().filter(|_| views.shown.is_none());
    let selected = strip(tabs, views).position(|entry| match entry {
        Entry::Tab(at) => active == Some(at),
        Entry::View(serial) => views.shown == Some(serial),
    });
    let count = tabs.len() + views.len();
    ui.container(Id::new("tabs-bar"), &bar, |ui| {
        let width = tab_width(ui.rect(Id::new("tabs")).map(|r| r.w), count);
        reveal(ui, selected, count, width);
        let (first, scroll) = (marks.len(), ui.scoped(Id::new("tabs")));
        ui.scroll(Id::new("tabs"), &row, |ui| {
            for entry in strip(tabs, views) {
                match entry {
                    Entry::Tab(index) => {
                        let Some(tab) = tabs.get(index) else {
                            continue;
                        };
                        let one = One {
                            id: Id::new("tab").with(tab.serial),
                            label: tab.data.label(),
                            lead: match tab.data.dot() {
                                slots::IDLE => Lead::None,
                                dot => Lead::Dot(dot),
                            },
                            selected: active == Some(index),
                            activate: TabAction::Activate(index),
                            close: TabAction::Close(index),
                        };
                        one_tab(ui, styles, marks, out, &one, width);
                    }
                    Entry::View(serial) => {
                        let Some(view) = views.get(serial) else {
                            continue;
                        };
                        let one = match &view.body {
                            Body::File(tab) => One {
                                id: Id::new("file-tab").with(serial),
                                label: &tab.label,
                                lead: Lead::Icon(if tab.dirty() {
                                    Icon::FilePen
                                } else {
                                    Icon::FileText
                                }),
                                selected: views.shown == Some(serial),
                                activate: TabAction::ActivateFile(serial),
                                close: TabAction::CloseFile(serial),
                            },
                            Body::Terminal(tab) => One {
                                id: Id::new("term-tab").with(serial),
                                label: tab.label(),
                                lead: Lead::Icon(Icon::Terminal),
                                selected: views.shown == Some(serial),
                                activate: TabAction::ActivateTerm(serial),
                                close: TabAction::CloseTerm(serial),
                            },
                            Body::Files(_) | Body::Details | Body::Prompt(_) => One {
                                id: Id::new("view-tab").with(serial),
                                label: view.label(),
                                lead: Lead::Icon(match &view.body {
                                    Body::Files(_) => Icon::Folder,
                                    Body::Details => Icon::Info,
                                    _ => Icon::MessageSquareText,
                                }),
                                selected: views.shown == Some(serial),
                                activate: TabAction::ActivateView(serial),
                                close: TabAction::CloseView(serial),
                            },
                        };
                        one_tab(ui, styles, marks, out, &one, width);
                    }
                }
            }
        });
        // icons of tabs scrolled out are not drawn: the toolkit does not
        // clip them
        clips.push((first, marks.len(), scroll));
        // never covered by tabs: a place that is always the window's
        ui.spacer(Sizing::Fixed(DRAG), Sizing::Fixed(size::TABS));
        let plus = IconButton {
            size: (height::CONTROL, height::CONTROL),
            icon: icon::ROW,
            radius: radius::CONTROL,
            on: menu.items.is_some(),
            enabled: menu.enabled,
        };
        if icon_button(
            ui,
            marks,
            Id::new("view-menu"),
            "Open view",
            Icon::Plus,
            plus,
        ) {
            out.push(TabAction::ViewMenu);
        }
        if let Some(items) = menu.items {
            chosen = super::viewmenu::menu(ui, styles, Id::new("view-menu"), items);
        }
    });
    chosen
}

/// The side of a view's kind icon.
const KIND: f32 = 14.0;
/// The gap between tabs.
const GAP: f32 = 4.0;
/// The narrowest a tab gets before the strip scrolls.
const MIN_TAB: f32 = 96.0;
/// The room kept at the strip's end that no tab covers.
const DRAG: f32 = 40.0;

/// How wide each tab is when `count` share a viewport of `room` points
/// (unknown on the first frame): `size::TAB`, shrinking evenly to
/// `MIN_TAB`, below which the strip scrolls.
fn tab_width(room: Option<f32>, count: usize) -> f32 {
    let Some(room) = room.filter(|_| count > 0) else {
        return size::TAB;
    };
    #[allow(clippy::cast_precision_loss)] // a dozen tabs
    let n = count as f32;
    ((room + GAP) / n - GAP).clamp(MIN_TAB, size::TAB)
}

/// Scrolls the strip so that the selected tab is inside the column,
/// when the selection or the count changed since the last frame. The
/// tabs are `width` wide with a gap of 4, so where a tab lies is known
/// before layout.
fn reveal(ui: &mut Ui, selected: Option<usize>, count: usize, width: f32) {
    type Seen = (Option<usize>, usize, u32, u32);
    // the width of the viewport comes from the frame before: wait for one
    let view = ui.rect(Id::new("tabs"));
    // a narrower window or a different tab width moves the tab as much as
    // a different selection does
    let now: Seen = (
        selected,
        count,
        width.to_bits(),
        view.map_or(0, |v| v.w.to_bits()),
    );
    if *ui.state::<Seen>(Id::new("revealed")) == now {
        return;
    }
    let Some(at) = selected else {
        *ui.state::<Seen>(Id::new("revealed")) = now;
        return;
    };
    let Some(view) = view else {
        ui.request_frame();
        return;
    };
    #[allow(clippy::cast_precision_loss)] // a dozen tabs
    let left = at as f32 * (width + GAP);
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

/// What leads a tab's title: nothing, the status dot of a conversation or
/// the icon of a view's kind.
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
    activate: TabAction,
    close: TabAction,
}

fn one_tab(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    out: &mut Vec<TabAction>,
    tab: &One,
    width: f32,
) {
    let style = Style::column()
        .size(Sizing::Fixed(width), Sizing::Fixed(size::TABS))
        .radius(0.0);
    let (selected, lead) = (tab.selected, tab.lead);
    let r = ui.clickable(tab.id, Role::Tab, tab.label, &style, |ui, response| {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::GROW)
            .padding(Edges::xy(8.0, 0.0))
            .gap(4.0)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("row"), &row, |ui| {
            match lead {
                Lead::None => {}
                Lead::Dot(dot) => {
                    let mark = Style::row()
                        .size(Sizing::Fixed(7.0), Sizing::Fixed(7.0))
                        .fill(Paint::indexed(dot))
                        .radius(3.5);
                    ui.container(Id::new("dot"), &mark, |_| {});
                }
                Lead::Icon(icon) => {
                    marks.push(Mark {
                        id: ui.scoped(Id::new("kind")),
                        icon,
                        size: KIND,
                        slot: if selected {
                            ev_ui::slot::TEXT
                        } else {
                            ev_ui::slot::TEXT_DIM
                        },
                    });
                    let glyph = Style::row().size(Sizing::Fixed(KIND), Sizing::Fixed(KIND));
                    ui.container(Id::new("kind"), &glyph, |_| {});
                }
            }
            let text = if selected {
                styles.control
            } else {
                styles.control_muted
            };
            let title = Style::row()
                .size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("title-box"), &title, |ui| {
                ui.label_truncated(Id::new("title"), tab.label, &text);
            });
            let close = IconButton {
                size: (20.0, 20.0),
                icon: 12.0,
                radius: 4.0,
                on: false,
                enabled: true,
            };
            if response.hovered() {
                if icon_button(ui, marks, Id::new("close"), "Close Tab", Icon::X, close) {
                    out.push(tab.close);
                }
            } else {
                ui.spacer(Sizing::Fixed(20.0), Sizing::Fixed(20.0));
            }
        });
        // the line under the selected tab
        let line = Style::row().size(Sizing::GROW, Sizing::Fixed(1.0));
        let line = if selected {
            line.fill(Paint::indexed(ev_ui::slot::TEXT_DIM))
        } else {
            line
        };
        ui.container(Id::new("line"), &line, |_| {});
    });
    if r.clicked() && !out.contains(&tab.close) {
        out.push(tab.activate);
    }
    if r.middle_clicked() {
        out.push(tab.close);
    }
}
