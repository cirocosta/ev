//! The sidebar's header: where to go, then the list's own line.
//!
//! ```text
//!  (+)  New session                         <- 32 points each
//!  Assistants                        +
//!  (o)  Assistant               Working
//!  (o)  Bug Scout   xps
//!
//!  Sessions                      =   Q      <- filter and search
//!  ...
//!  Archive                    Settings
//! ```
//!
//! Icons start on the sidebar's text edge ([`side::TEXT`], 16) and every
//! fill (a row's hover, the field's box) one chrome bleed outside it, so the
//! block is padded by [`side::FILL`] and each box pads its own text by the
//! bleed. The filter and the search are icons until they are used: the
//! search takes the whole line while it is open, and a filter in force is
//! named where "Sessions" stood. Menus are floating layers under their
//! trigger (232 wide at most).

use std::fmt::Write as _;

use ev_draw::color::Paint;
use ev_protocol::session_labels::Label;
use ev_ui::{
    Align, Anchor, Edges, Id, Role, Side, Sizing, Style, TextFieldState, TextFieldStyle, Ui,
};

use super::controls::{IconButton, icon_button};
use super::popup::{self, Item, Popup};

/// The widest a filter's menu gets.
const MENU_WIDTH: f32 = 232.0;
/// The tallest a filter's menu gets.
const MENU_HEIGHT: f32 = 400.0;
use crate::icons::{self, Icon, Mark};
use crate::theme::{Styles, height, icon, radius, role, side, slots, space};

/// The menus the header opens.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Menu {
    /// The machine and the label the list keeps.
    Filter,
}

/// Whether the search field shows.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Searching {
    #[default]
    Closed,
    /// Open, and not focused yet: its first frame.
    Opening,
    /// Open. An empty field that loses the keyboard closes.
    Open,
}

/// The filters' state.
#[derive(Default)]
pub struct Filters {
    /// The search field.
    pub field: TextFieldState,
    /// The machine chosen, by name.
    pub machine: Option<String>,
    /// The selected session label.
    pub label: ev_live::LabelFilter,
    /// Reuse the caption buffer for the selected pair and every menu item.
    label_text: String,
    /// The menu open.
    pub menu: Option<Menu>,
    /// Open the search and focus its field in the next frame.
    pub focus: bool,
    /// The search field stands in place of the list's name.
    pub searching: Searching,
}

impl Filters {
    /// What the hub's rows follow: the search, the machine, the
    /// label, and the old sidebar's rule that a closed session, and
    /// what it started, is archived and not listed.
    pub fn filter(&self) -> ev_live::Filter {
        ev_live::Filter {
            query: self.field.text().to_owned(),
            machine: self.machine.as_deref().map(Into::into),
            label: self.label.clone(),
            hide_closed: true,
        }
    }

    /// Clear only the filters that exclude the opened session.
    pub(crate) fn reveal(
        &mut self,
        key: &ev_live::SessionKey,
        snap: &ev_live::DirectorySnap,
    ) -> bool {
        // A new choice can be waiting for the hub's next publication.
        // Decide against the controls, not the last published filter.
        let pending;
        let filter = if self.sends(&snap.filter) {
            &*snap.filter
        } else {
            pending = self.filter();
            &pending
        };
        let Some(why) = snap
            .hiding_for(key, filter)
            .filter(ev_live::directory::Hiding::filtered)
        else {
            return false;
        };
        if why.machine {
            self.machine = None;
        }
        if why.query {
            self.field.clear();
        }
        if why.label {
            self.label = ev_live::LabelFilter::Any;
        }
        true
    }

    /// Whether `sent` is the filter these choices make, compared in place:
    /// a frame whose filter did not change builds none.
    pub fn sends(&self, sent: &ev_live::Filter) -> bool {
        sent.query == self.field.text()
            && sent.machine.as_deref() == self.machine.as_deref()
            && sent.label == self.label
            && sent.hide_closed
    }
}

/// What the reader did in the header in a frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // each is a control of its own
pub struct Out {
    /// The query, the machine or the label changed.
    pub changed: bool,
    /// "New session".
    pub new: bool,
    /// The assistant clicked, by its place in the rows given.
    pub assistant: Option<usize>,
    /// The search field was put away with the keyboard in it.
    pub closed: bool,
    pub archive: bool,
    pub settings: bool,
    pub new_assistant: bool,
    /// "Machine page" of the machine filter: the page of the machine
    /// chosen.
    pub machine_page: Option<String>,
}

/// A choice of a filter menu: the key it sets and what it says.
pub type Choice = (String, String);

/// The machines and labels the menus list.
pub struct Choices<'a> {
    /// `(name, label)` of each machine.
    pub machines: &'a [Choice],
    /// Labels from the unfiltered directory.
    pub labels: &'a [Label],
}

/// An assistant's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assistant {
    pub id: Option<ev_protocol::assistants::NamedAssistantId>,
    pub machine: std::sync::Arc<str>,
    /// Its name: "Assistant", or what a person called it.
    pub title: std::sync::Arc<str>,
    /// What it asks of the reader, and the ink.
    pub state: Option<(&'static str, u8)>,
    /// It said something the reader has not seen.
    pub unread: bool,
    /// Its tab is the one on screen.
    pub active: bool,
}

impl Assistant {
    /// What a screen reader says for the row.
    pub fn spoken(&self) -> String {
        let state = self.state.map_or("", |state| state.0);
        let new = if self.unread { "New result" } else { "" };
        [&self.title, &self.machine, state, new]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The label of the chosen key, or `all`.
fn label_of<'a>(choices: &'a [Choice], chosen: Option<&'a String>, all: &'a str) -> &'a str {
    chosen.map_or(all, |key| {
        choices
            .iter()
            .find(|(k, _)| k == key)
            .map_or(key.as_str(), |(_, label)| label.as_str())
    })
}

/// Declares the block. `window` is the window's size, which bounds the
/// menus.
pub fn header(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    choices: &Choices,
    (assistants, can_create): (&[(Assistant, String)], bool),
    marks: &mut Vec<Mark>,
    window: (f32, f32),
) -> Out {
    let mut out = Out::default();
    let block = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: side::FILL,
            right: side::FILL,
            top: 0.0,
            bottom: space::S4,
        })
        // between two rows' fills, as between the sessions' cards
        .gap(space::S2);
    ui.container(Id::new("filters"), &block, |ui| {
        let new = Row::new("New session", Some(Icon::SquarePen));
        out.new = row(ui, styles, marks, Id::new("new"), &new);
        if can_create || !assistants.is_empty() {
            section_gap(ui);
            ui.container(Id::new("assistants-line"), &section_line(), |ui| {
                ui.label_truncated(Id::new("l"), "Assistants", &styles.label);
                if can_create {
                    ui.spacer(Sizing::GROW, Sizing::FIT);
                    out.new_assistant = icon_button(
                        ui,
                        marks,
                        Id::new("assistant-create"),
                        "New assistant",
                        Icon::Plus,
                        IconButton::CONTROL,
                    );
                }
            });
        }
        // one machine needs no name; with more, each row says whose it is
        let named = assistants.len() > 1;
        for (at, (assistant, spoken)) in assistants.iter().enumerate() {
            let look = Row {
                aside: if named || assistant.id.is_some() {
                    &assistant.machine
                } else {
                    ""
                },
                state: assistant.state,
                strong: assistant.unread,
                on: assistant.active,
                spoken,
                ..Row::new(&assistant.title, None)
            };
            if row(
                ui,
                styles,
                marks,
                Id::within(
                    Id::within(Id::new("assistant"), Id::new(&assistant.machine)),
                    Id::new(assistant.id.as_ref().map_or("default", |id| id.as_str())),
                ),
                &look,
            ) {
                out.assistant = Some(at);
            }
        }
        section_gap(ui);
        list_line(ui, styles, filters, choices, marks, &mut out, window);
    });
    out
}

pub fn footer(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, out: &mut Out) {
    let footer = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(side::FILL, 0.0));
    ui.container(Id::new("sidebar-footer"), &footer, |ui| {
        let rule = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(1.0))
            .fill(Paint::indexed(role::LINE));
        ui.container(Id::new("footer-rule"), &rule, |_| {});
        let line = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(0.0, space::S4))
            .gap(space::S2);
        ui.container(Id::new("footer-actions"), &line, |ui| {
            out.archive = row(
                ui,
                styles,
                marks,
                Id::new("archive"),
                &Row::new("Archive", Some(Icon::Archive)),
            );
            out.settings = row(
                ui,
                styles,
                marks,
                Id::new("settings"),
                &Row::new("Settings", Some(Icon::Settings)),
            );
        });
    });
}

/// How one of the rows over the list looks.
struct Row<'a> {
    label: &'a str,
    /// What a screen reader says.
    spoken: &'a str,
    icon: Option<Icon>,
    /// A quiet word after the label.
    aside: &'a str,
    /// A word at the right, and its ink.
    state: Option<(&'static str, u8)>,
    strong: bool,
    /// It is what the window shows.
    on: bool,
    /// Its menu is open: it looks as under the pointer.
    hovered: bool,
}

impl<'a> Row<'a> {
    fn new(label: &'a str, icon: Option<Icon>) -> Self {
        Self {
            label,
            spoken: label,
            icon,
            aside: "",
            state: None,
            strong: false,
            on: false,
            hovered: false,
        }
    }
}

/// One row: an icon on the text edge, the label, and what stands at its
/// right. Returns whether it was clicked.
fn row(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, id: Id, look: &Row) -> bool {
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::LIST - space::S2))
        .padding(Edges::xy(side::TEXT - side::FILL, 0.0))
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if look.on || look.hovered {
        style = style.fill(Paint::indexed(if look.on {
            slots::SELECTED
        } else {
            ev_ui::slot::HOVER
        }));
    }
    ui.clickable(id, Role::Button, look.spoken, &style, |ui, _| {
        if let Some(icon) = look.icon {
            icons::declare(ui, marks, Id::new("icon"), icon, icon::ROW, role::TEXT_2);
        }
        let text = if look.strong {
            &styles.ui_medium
        } else {
            &styles.ui
        };
        // a long name is cut here, so that the state word keeps its room
        let name = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("name"), &name, |ui| {
            ui.label_truncated(Id::new("label"), look.label, text);
            if !look.aside.is_empty() {
                ui.label_truncated(Id::new("aside"), look.aside, &styles.row_meta);
            }
        });
        if let Some((word, ink)) = look.state {
            let style = styles.row_meta.with_paint(Paint::indexed(ink));
            ui.label(Id::new("state"), word, &style, false);
        }
    })
    .clicked()
}

fn section_gap(ui: &mut Ui) {
    ui.spacer(Sizing::GROW, Sizing::Fixed(space::S12 - space::S2));
}

fn section_line() -> Style {
    Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .padding(Edges {
            left: side::TEXT - side::FILL,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center)
}

/// The list's own line: its name, or the filter in force, with the filter
/// and the search at its right; the search field while it is open.
fn list_line(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    choices: &Choices,
    marks: &mut Vec<Mark>,
    out: &mut Out,
    window: (f32, f32),
) {
    if filters.focus && filters.searching == Searching::Closed {
        filters.searching = Searching::Opening;
    }
    if filters.searching != Searching::Closed || !filters.field.is_empty() {
        search(ui, styles, filters, marks, out);
        return;
    }
    ui.container(Id::new("list-line"), &section_line(), |ui| {
        let kept = filters.machine.is_some() || filters.label != ev_live::LabelFilter::Any;
        let name = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("name"), &name, |ui| {
            if !kept {
                ui.label_truncated(Id::new("l"), "Sessions", &styles.label);
            }
            // a filter in force stands where the name was
            if filters.machine.is_some() {
                let machine = label_of(choices.machines, filters.machine.as_ref(), "");
                ui.label_truncated(Id::new("machine"), machine, &styles.label);
            }
            let label = match &filters.label {
                ev_live::LabelFilter::Any => None,
                ev_live::LabelFilter::Unlabeled => Some("Unlabeled"),
                ev_live::LabelFilter::Pair(pair) => {
                    Some(label_caption(&mut filters.label_text, pair))
                }
            };
            if let Some(label) = label {
                ui.label_truncated(Id::new("label"), label, &styles.label);
            }
        });
        let open = filters.menu == Some(Menu::Filter);
        if icon_button(
            ui,
            marks,
            trigger_id(Menu::Filter),
            "Filter sessions",
            Icon::ListFilter,
            IconButton::CONTROL.on(open || kept),
        ) {
            filters.menu = if open { None } else { Some(Menu::Filter) };
        }
        menu(ui, styles, filters, choices, out, window);
        if icon_button(
            ui,
            marks,
            Id::new("open-search"),
            "Search sessions",
            Icon::Search,
            IconButton::CONTROL,
        ) {
            filters.focus = true;
            ui.request_frame();
        }
    });
}

fn trigger_id(_: Menu) -> Id {
    Id::new("trigger-filter")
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
    if focused {
        filters.searching = Searching::Open;
    } else if filters.searching == Searching::Open && !filters.focus && filters.field.is_empty() {
        // left with nothing typed: the list has its name again
        filters.searching = Searching::Closed;
        ui.request_frame();
    }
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
        let mut close = false;
        if field.escaped {
            close = filters.field.is_empty();
            if !close {
                filters.field.clear();
                out.changed = true;
            }
        }
        if icon_button(
            ui,
            marks,
            Id::new("clear"),
            "Close search",
            Icon::X,
            IconButton::INLINE,
        ) {
            out.changed |= !filters.field.is_empty();
            filters.field.clear();
            close = true;
        }
        if close {
            filters.searching = Searching::Closed;
            out.closed = true;
            ui.request_frame();
        }
    });
}

fn label_caption<'a>(buffer: &'a mut String, label: &Label) -> &'a str {
    buffer.clear();
    write!(buffer, "{label}").expect("writing to a string");
    buffer
}

/// The filter menu's labels, numbered from `first`; the one chosen.
fn label_items(
    ui: &mut Ui,
    styles: &Styles,
    filters: &mut Filters,
    labels: &[Label],
    first: u64,
) -> Option<ev_live::LabelFilter> {
    use ev_live::LabelFilter;

    let on = &filters.label;
    let mut chosen = None;
    Popup::MENU.rule(ui, Id::new("label-rule"));
    Popup::MENU.section(ui, styles, Id::new("labels"), "Label");
    if item(ui, styles, first, "Any label", *on == LabelFilter::Any) {
        chosen = Some(LabelFilter::Any);
    }
    let unlabeled = *on == LabelFilter::Unlabeled;
    if item(ui, styles, first + 1, "Unlabeled", unlabeled) {
        chosen = Some(LabelFilter::Unlabeled);
    }
    for (at, label) in labels.iter().enumerate() {
        let is_on = matches!(on, LabelFilter::Pair(pair) if pair == label);
        let caption = label_caption(&mut filters.label_text, label);
        if item(ui, styles, first + 2 + at as u64, caption, is_on) {
            chosen = Some(LabelFilter::Pair(label.clone()));
        }
    }
    chosen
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
) {
    if filters.menu != Some(Menu::Filter) {
        return;
    }
    let trigger = trigger_id(Menu::Filter);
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
        // the filter's trigger is by the sidebar's right edge
        align: Align::End,
        offset: ev_draw::geom::Point::new(0.0, space::S4),
    };
    let mut chosen: Option<Pick> = None;
    ui.floating(
        Id::new("menu").with(Menu::Filter as u64),
        at,
        &panel,
        |ui| {
            ui.scroll(
                Id::new("filter-scroll"),
                &Style::column().size(Sizing::GROW, Sizing::fit(0.0, height)),
                |ui| {
                    Popup::MENU.section(ui, styles, Id::new("machines"), "Machine");
                    if item(ui, styles, 0, "All machines", filters.machine.is_none()) {
                        chosen = Some(Pick::Machine(None));
                    }
                    for (at, (key, label)) in choices.machines.iter().enumerate() {
                        let on = filters.machine.as_ref() == Some(key);
                        if item(ui, styles, at as u64 + 1, label, on) {
                            chosen = Some(Pick::Machine(Some(key.clone())));
                        }
                    }
                    // after every machine's place
                    let labels_first = choices.machines.len() as u64 + 1;
                    if let Some(label) =
                        label_items(ui, styles, filters, choices.labels, labels_first)
                    {
                        chosen = Some(Pick::Label(label));
                    }
                    // the page of the machine the list is filtered to: an
                    // action, ruled off from the choices
                    let last = labels_first + 2 + choices.labels.len() as u64;
                    if let Some(machine) = &filters.machine {
                        Popup::MENU.rule(ui, Id::new("pages"));
                        if item(ui, styles, last, "Machine page", false) {
                            chosen = Some(Pick::Page(machine.clone()));
                        }
                    }
                },
            );
        },
    );
    match chosen {
        Some(Pick::Machine(machine)) => {
            filters.machine = machine;
            out.changed = true;
        }
        Some(Pick::Label(label)) => {
            filters.label = label;
            out.changed = true;
        }
        Some(Pick::Page(machine)) => out.machine_page = Some(machine),
        None => return,
    }
    filters.menu = None;
}

enum Pick {
    Machine(Option<String>),
    Label(ev_live::LabelFilter),
    Page(String),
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
    use super::{Filters, Label, label_caption};

    #[test]
    fn revealing_a_session_uses_the_pending_search_not_the_published_search() {
        use ev_live::{Directory, Filter, SessionKey, SessionStatus, Summary};
        let key = SessionKey::new("alpha", "approval");
        let mut directory = Directory::new();
        directory.relist(
            &"alpha".into(),
            &[Summary {
                incarnation: None,
                key: key.clone(),
                title: "approval".into(),
                status: SessionStatus::Question,
                updated_ms: 0,
                parent: None,
                depth: 0,
                cwd: "".into(),
                activity: "".into(),
                last_turn: None,
                extra: None,
            }],
        );
        directory.set_filter(Filter {
            query: "visible".into(),
            hide_closed: true,
            ..Filter::default()
        });
        let hidden = directory.snapshot();
        assert!(hidden.find(&key).unwrap().shown.is_none());
        let mut controls = Filters::default();
        controls.field.set_text("approval");
        // The asynchronous directory still has the earlier query. The
        // reader's pending query matches, so opening must not clear it.
        assert!(!controls.reveal(&key, &hidden));
        assert_eq!(controls.field.text(), "approval");

        directory.set_filter(controls.filter());
        let shown = directory.snapshot();
        assert!(shown.find(&key).unwrap().shown.is_some());
        controls.field.set_text("visible");
        // Conversely the new query hides this row, even though the old
        // published snapshot still shows it.
        assert!(controls.reveal(&key, &shown));
        assert!(controls.field.is_empty());
    }

    #[test]
    fn label_captions_keep_the_entire_key_and_value() {
        let mut buffer = String::new();
        let text = format!("{}={}", "k".repeat(128), "é".repeat(128));
        let pair = Label::parse(&text).unwrap();
        assert_eq!(label_caption(&mut buffer, &pair), text);
        assert_eq!(
            label_caption(&mut buffer, &Label::parse("k=x").unwrap()),
            "k=x"
        );
    }

    #[test]
    fn the_sent_filter_is_compared_as_the_built_one_is() {
        use ev_live::LabelFilter;
        let labels = [
            LabelFilter::Any,
            LabelFilter::Unlabeled,
            LabelFilter::Pair(Label::parse("team=a").unwrap()),
            LabelFilter::Pair(Label::parse("team=b").unwrap()),
            LabelFilter::Pair(Label::parse("area=b").unwrap()),
        ];
        let mut cases = Vec::new();
        for query in ["", "fix"] {
            for machine in [None, Some("alpha")] {
                for label in &labels {
                    let mut filters = Filters::default();
                    filters.field.set_text(query);
                    filters.machine = machine.map(str::to_owned);
                    filters.label = label.clone();
                    let sent = filters.filter();
                    assert_eq!(sent.query, query);
                    assert_eq!(sent.machine.as_deref(), machine);
                    assert_eq!(&sent.label, label);
                    assert!(sent.hide_closed);
                    cases.push((filters, sent));
                }
            }
        }
        for (filters, sent) in &cases {
            for (_, other) in &cases {
                assert_eq!(filters.sends(other), sent == other, "{sent:?} vs {other:?}");
            }
        }
    }
}
