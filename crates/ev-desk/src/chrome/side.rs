//! The sidebar's header: the "Sessions" title with "+ New" and "More",
//! the search field, and the machine and project filters.
//!
//! ```text
//!  Sessions                 + New  More      <- 28 points tall
//!  [ (o) Search sessions            ]       <- 28 points, the field edge
//!  All machines v  All projects v           <- ghost menu buttons, 28
//! ```
//!
//! Every text starts on the sidebar's text edge ([`side::TEXT`], 16) and
//! every fill (a button's hover, the field's box) one chrome bleed outside
//! it, so the block is padded by [`side::FILL`] and each box pads its own
//! text by the bleed. Its rows are 4 apart and 8 above the list. The filters
//! open menus as floating layers under their trigger (232 wide at most,
//! 288 tall at most); choosing an item closes the menu and changes the
//! filter. "+ New" opens Home; the pages "More" leads to that do not exist
//! yet are drawn, and choosing them does nothing but close the menu
//! (Settings opens the Settings page, "New in directory..." the directory
//! page).

use ev_draw::color::Paint;
use ev_ui::{Align, Anchor, Edges, Id, Side, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use super::controls::{Button, IconButton, Kind, button, icon_button};
use super::popup::{self, Item, Popup};

/// The widest a filter's menu gets.
const MENU_WIDTH: f32 = 232.0;
/// The tallest a filter's menu gets.
const MENU_HEIGHT: f32 = 288.0;
use crate::icons::{self, Icon, Mark};
use crate::theme::{Styles, bleed, height, icon, radius, role, side, space};
use ev_draw::text::{ShapeCache, Shaper};

/// The menus the header opens.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Menu {
    /// The machine filter.
    Machine,
    /// The project filter.
    Project,
    /// The "More" menu.
    More,
}

/// What a "More" item leads to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum More {
    /// "New in directory...".
    Directory,
    /// "Manage projects...": not built.
    Projects,
    /// "Settings...".
    Settings,
    /// "Connect machine...": not built.
    Connect,
    /// "Archives...": not built.
    Archives,
}

/// The filters' state.
#[derive(Default)]
pub struct Filters {
    /// The search field.
    pub field: TextFieldState,
    /// The machine chosen, by name.
    pub machine: Option<String>,
    /// The project chosen, by key (the empty key is "Unassigned").
    pub project: Option<String>,
    /// The names of the projects the window knows, by id and sorted by it,
    /// for the search to match a project's name (`Desk::set_projects`).
    pub names: std::sync::Arc<[(std::sync::Arc<str>, std::sync::Arc<str>)]>,
    /// The menu open.
    pub menu: Option<Menu>,
    /// Focus the search field in the next frame.
    pub focus: bool,
}

impl Filters {
    /// What the hub's rows follow: the search, the machine, the
    /// project, and the old sidebar's rule that a closed session, and
    /// what it started, is archived and not listed.
    pub fn filter(&self) -> ev_live::Filter {
        ev_live::Filter {
            query: self.field.text().to_owned(),
            machine: self.machine.as_deref().map(Into::into),
            // the empty key is the sessions with no project: the only
            // one the menu lists until projects are built
            project: match self.project.as_deref() {
                None => ev_live::ProjectFilter::Any,
                Some("") => ev_live::ProjectFilter::Unassigned,
                Some(id) => ev_live::ProjectFilter::Id(id.into()),
            },
            hide_closed: true,
            project_names: std::sync::Arc::clone(&self.names),
        }
    }

    /// Whether `sent` is the filter these choices make, compared in place:
    /// a frame whose filter did not change builds none.
    pub fn sends(&self, sent: &ev_live::Filter) -> bool {
        let project = match (self.project.as_deref(), &sent.project) {
            (None, ev_live::ProjectFilter::Any)
            | (Some(""), ev_live::ProjectFilter::Unassigned) => true,
            (Some(id), ev_live::ProjectFilter::Id(sent)) => !id.is_empty() && **sent == *id,
            _ => false,
        };
        sent.query == self.field.text()
            && sent.machine.as_deref() == self.machine.as_deref()
            && project
            && sent.hide_closed
            && sent.project_names == self.names
    }
}

/// Whether two filters select the same sessions as the reader chose
/// them: the search, the machine, the project and the rule on closed
/// sessions. The project names they carry are the catalog's labels, not
/// a choice, so a rename or a new name for the same selection is the same
/// selection.
pub fn same_selection(a: &ev_live::Filter, b: &ev_live::Filter) -> bool {
    a.query == b.query
        && a.machine == b.machine
        && a.project == b.project
        && a.hide_closed == b.hide_closed
}

/// What the reader did in the header in a frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// The query, the machine or the project changed.
    pub changed: bool,
    /// "+ New".
    pub new: bool,
    /// An item of the "More" menu.
    pub more: Option<More>,
    /// "Machine page" of the machine filter: the page of the machine
    /// chosen.
    pub machine_page: Option<String>,
    /// "Project page" of the project filter: the page of the project
    /// chosen, by id.
    pub project_page: Option<String>,
}

/// A choice of a filter menu: the key it sets and what it says.
pub type Choice = (String, String);

/// The machines and projects the menus list.
pub struct Choices<'a> {
    /// `(name, label)` of each machine.
    pub machines: &'a [Choice],
    /// `(key, label)` of each project.
    pub projects: &'a [Choice],
}

const ITEMS: [(More, &str); 5] = [
    (More::Directory, "New in directory\u{2026}"),
    (More::Projects, "Manage projects\u{2026}"),
    (More::Settings, "Settings\u{2026}"),
    (More::Connect, "Connect machine\u{2026}"),
    (More::Archives, "Archives\u{2026}"),
];

/// The label of the chosen key, or `all`.
fn label_of<'a>(choices: &'a [Choice], chosen: Option<&'a String>, all: &'a str) -> &'a str {
    chosen.map_or(all, |key| {
        choices
            .iter()
            .find(|(k, _)| k == key)
            .map_or(key.as_str(), |(_, label)| label.as_str())
    })
}

/// What the header measures its filters' labels with, and the sidebar's
/// width they share.
pub struct Measure<'a> {
    /// The window's shaper.
    pub shaper: &'a dyn Shaper,
    /// The shapes kept across frames: a label measured once is a lookup.
    pub shapes: &'a ShapeCache,
    /// The sidebar's width.
    pub width: f32,
}

impl Measure<'_> {
    /// The width a ghost menu button with `label` asks for: the label,
    /// the chevron and its gap, and the bleed on both sides.
    fn trigger(&self, styles: &Styles, label: &str) -> f32 {
        let text = self
            .shapes
            .shape(self.shaper, label, &[crate::text::run(label, styles.ui)])
            .width();
        text + space::S4 + icon::SMALL + 2.0 * bleed::CHROME
    }
}

/// Declares the block. `window` is the window's size, which bounds the
/// menus. The two filters share a row while both labels fit; when they
/// do not, they stack on two rows instead of cutting both.
pub fn header(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    choices: &Choices,
    marks: &mut Vec<Mark>,
    (window, measure): ((f32, f32), &Measure),
) -> Out {
    let mut out = Out::default();
    let block = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: side::FILL,
            right: side::FILL,
            top: 0.0,
            bottom: space::S8,
        })
        .gap(space::S4);
    ui.container(Id::new("filters"), &block, |ui| {
        title_row(ui, styles, filters, choices, &mut out, window, marks);
        search(ui, styles, filters, marks, &mut out);
        let both = {
            let machine = label_of(choices.machines, filters.machine.as_ref(), "All machines");
            let project = label_of(choices.projects, filters.project.as_ref(), "All projects");
            measure.trigger(styles, machine) + space::S4 + measure.trigger(styles, project)
        };
        let chips = if both <= measure.width - 2.0 * side::FILL {
            Style::row()
        } else {
            Style::column()
        }
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4);
        ui.container(Id::new("chips"), &chips, |ui| {
            let machine = label_of(choices.machines, filters.machine.as_ref(), "All machines");
            trigger(ui, styles, &mut filters.menu, Menu::Machine, machine, marks);
            menu(
                ui,
                styles,
                filters,
                choices,
                &mut out,
                window,
                Menu::Machine,
            );
            let project = label_of(choices.projects, filters.project.as_ref(), "All projects");
            trigger(ui, styles, &mut filters.menu, Menu::Project, project, marks);
            menu(
                ui,
                styles,
                filters,
                choices,
                &mut out,
                window,
                Menu::Project,
            );
        });
    });
    out
}

fn trigger_id(menu: Menu) -> Id {
    match menu {
        Menu::Machine => Id::new("trigger-machine"),
        Menu::Project => Id::new("trigger-project"),
        Menu::More => Id::new("trigger-more"),
    }
}

/// "Sessions", "+ New" and "More": a heading on the text edge and two
/// ghost buttons whose labels end on the right text edge.
fn title_row(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    choices: &Choices,
    out: &mut Out,
    window: (f32, f32),
    marks: &mut Vec<Mark>,
) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .align(Align::Start, Align::Center);
    ui.container(Id::new("title-row"), &row, |ui| {
        let title = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges {
                left: side::TEXT - side::FILL,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            })
            .align(Align::Start, Align::Center);
        ui.container(Id::new("title-box"), &title, |ui| {
            ui.label_truncated(Id::new("title"), "Sessions", &styles.ui_strong);
        });
        let new = Button::new(Kind::Ghost, "New")
            .icon(Icon::Plus)
            .small_icon()
            .chrome();
        out.new = button(ui, styles, Some(marks), Id::new("new"), new);
        more_trigger(ui, styles, filters, out, choices, window);
    });
}

fn more_trigger(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    out: &mut Out,
    choices: &Choices,
    window: (f32, f32),
) {
    let open = filters.menu == Some(Menu::More);
    let more = Button::new(Kind::Ghost, "More").chrome().on(open);
    if button(ui, styles, None, trigger_id(Menu::More), more) {
        filters.menu = if open { None } else { Some(Menu::More) };
    }
    menu(ui, styles, filters, choices, out, window, Menu::More);
}

/// The search field, with its magnifier and a button that clears it: a
/// control-tall box on the window's tone, the field's resting edge
/// stepping to its focused edge while it has the keyboard, the magnifier
/// on the text edge.
fn search(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    marks: &mut Vec<Mark>,
    out: &mut Out,
) {
    let background = ui.theme().background;
    let field_id = Id::within(ui.scoped(Id::new("search")), Id::new("search-field"));
    let focused = ui.focused() == Some(field_id);
    let (width, edge) = if focused {
        (super::controls::FOCUS_EDGE, role::TEXT_2)
    } else {
        (super::controls::EDGE, role::LINE_STRONG)
    };
    let box_style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .fill(background)
        .border(width, Paint::indexed(edge))
        // the clear button is a 20-point square, 4 from the box's edges
        .padding(Edges {
            left: side::TEXT - side::FILL,
            right: (height::CONTROL - height::INLINE) / 2.0,
            top: 0.0,
            bottom: 0.0,
        })
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("search"), &box_style, |ui| {
        icons::declare(
            ui,
            marks,
            Id::new("magnifier"),
            Icon::Search,
            icon::ROW,
            role::TEXT_3,
        );
        if std::mem::take(&mut filters.focus) {
            ui.focus(Id::new("search-field"));
        }
        let mut style = TextFieldStyle::from_theme(ui.theme()).single_line();
        style.text = styles.ui;
        // the placeholder says what the field is for: the second ink
        style.placeholder = styles.ui.with_paint(Paint::indexed(role::TEXT_2));
        style.padding = Edges::all(0.0);
        style.fill = None;
        style.border = None;
        style.focus_border = None;
        style.radius = 0.0;
        let field = ui.text_field(
            Id::new("search-field"),
            &mut filters.field,
            "Search sessions",
            &style,
        );
        if field.changed {
            out.changed = true;
        }
        if field.escaped && !filters.field.is_empty() {
            filters.field.clear();
            out.changed = true;
        }
        if !filters.field.is_empty()
            && icon_button(
                ui,
                marks,
                Id::new("clear"),
                "Clear search",
                Icon::X,
                IconButton::INLINE,
            )
        {
            filters.field.clear();
            filters.focus = true;
            out.changed = true;
        }
    });
}

/// A filter's trigger: a ghost menu button, the chosen label cut to the
/// room the row leaves and a 12-point chevron.
fn trigger(
    ui: &mut Ui,
    styles: &Styles,
    state: &mut Option<Menu>,
    kind: Menu,
    label: &str,
    marks: &mut Vec<Mark>,
) {
    let open = *state == Some(kind);
    let spec = Button::new(Kind::Ghost, label)
        .chrome()
        .menu()
        .truncate()
        .on(open);
    if button(ui, styles, Some(marks), trigger_id(kind), spec) {
        *state = if open { None } else { Some(kind) };
    }
}

/// The open menu, a floating layer under its trigger. It is declared right
/// after the trigger, in the trigger's scope, which is where the float
/// finds the node it hangs from.
fn menu(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    choices: &Choices,
    out: &mut Out,
    window: (f32, f32),
    kind: Menu,
) {
    if filters.menu != Some(kind) {
        return;
    }
    let trigger = trigger_id(kind);
    if ui.pressed_outside(trigger) {
        filters.menu = None;
        return;
    }
    // within the window, a side's inset from its edges
    let width = (window.0 - 2.0 * side::TEXT).clamp(1.0, MENU_WIDTH);
    let height = (window.1 - 2.0 * side::TEXT).clamp(1.0, MENU_HEIGHT);
    let panel = Popup::MENU
        .panel()
        .size(Sizing::Fixed(width), Sizing::fit(0.0, height));
    let at = Anchor::Node {
        id: trigger,
        side: Side::Below,
        align: Align::Start,
        offset: ev_draw::geom::Point::new(0.0, space::S4),
    };
    let mut chosen: Option<Pick> = None;
    ui.floating(
        Id::new("menu").with(kind as u64),
        at,
        &panel,
        |ui| match kind {
            Menu::Machine => {
                let all = filters.machine.is_none();
                if item(ui, styles, 0, "All machines", all) {
                    chosen = Some(Pick::Machine(None));
                }
                for (at, (key, label)) in choices.machines.iter().enumerate() {
                    let on = filters.machine.as_ref() == Some(key);
                    if item(ui, styles, at as u64 + 1, label, on) {
                        chosen = Some(Pick::Machine(Some(key.clone())));
                    }
                }
                // the page of the machine the list is filtered to: an
                // action, ruled off from the choices
                if let Some(machine) = &filters.machine {
                    let at = choices.machines.len() as u64 + 1;
                    Popup::MENU.rule(ui, Id::new("rule"));
                    if item(ui, styles, at, "Machine page", false) {
                        chosen = Some(Pick::Page(machine.clone()));
                    }
                }
            }
            Menu::Project => {
                let all = filters.project.is_none();
                if item(ui, styles, 0, "All projects", all) {
                    chosen = Some(Pick::Project(None));
                }
                for (at, (key, label)) in choices.projects.iter().enumerate() {
                    let on = filters.project.as_ref() == Some(key);
                    if item(ui, styles, at as u64 + 1, label, on) {
                        chosen = Some(Pick::Project(Some(key.clone())));
                    }
                }
                // the page of the project the list is filtered to
                if let Some(project) = &filters.project {
                    let at = choices.projects.len() as u64 + 1;
                    Popup::MENU.rule(ui, Id::new("rule"));
                    if item(ui, styles, at, "Project page", false) {
                        chosen = Some(Pick::ProjectPage(project.clone()));
                    }
                }
            }
            Menu::More => {
                for (at, (what, label)) in ITEMS.iter().enumerate() {
                    if item(ui, styles, at as u64, label, false) {
                        chosen = Some(Pick::More(*what));
                    }
                }
            }
        },
    );
    match chosen {
        Some(Pick::Machine(machine)) => {
            filters.machine = machine;
            out.changed = true;
        }
        Some(Pick::Project(project)) => {
            filters.project = project;
            out.changed = true;
        }
        Some(Pick::More(what)) => out.more = Some(what),
        Some(Pick::Page(machine)) => out.machine_page = Some(machine),
        Some(Pick::ProjectPage(project)) => out.project_page = Some(project),
        None => return,
    }
    filters.menu = None;
}

enum Pick {
    Machine(Option<String>),
    Project(Option<String>),
    More(More),
    Page(String),
    ProjectPage(String),
}

/// One item of a menu: the popup's row, a check on the chosen one.
fn item(ui: &mut Ui, styles: &Styles, at: u64, label: &str, chosen: bool) -> bool {
    let row = Item {
        checked: chosen,
        ..Item::new(label)
    };
    popup::item(ui, styles, &Popup::MENU, Id::new("item").with(at), row)
}

#[cfg(test)]
mod tests {
    use super::Filters;

    #[test]
    fn the_sent_filter_is_compared_as_the_built_one_is() {
        let choices = |query: &str, machine: Option<&str>, project: Option<&str>| {
            let mut filters = Filters::default();
            filters.field.set_text(query);
            filters.machine = machine.map(str::to_owned);
            filters.project = project.map(str::to_owned);
            filters
        };
        let all: Vec<Filters> = ["", "fix"]
            .into_iter()
            .flat_map(|query| {
                [None, Some("alpha")].into_iter().flat_map(move |machine| {
                    [None, Some(""), Some("ev")]
                        .into_iter()
                        .map(move |project| choices(query, machine, project))
                })
            })
            .collect();
        for (a, filters) in all.iter().enumerate() {
            for (b, other) in all.iter().enumerate() {
                assert_eq!(
                    filters.sends(&other.filter()),
                    filters.filter() == other.filter(),
                    "choices {a} against the filter of {b}"
                );
            }
        }
    }
}
