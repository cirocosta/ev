//! The drawing tools and the brush popovers.

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_ui::{Align, Anchor, Id, Role, Side, Sizing, Style, Ui};

use super::{Brush, Ink, Shape, Tool, Weight};
use crate::chrome::controls::{Button, IconButton, Kind, button, icon_button};
use crate::chrome::popup::{self, Item, Popup};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, height, radius, role, space};

impl Tool {
    fn icon(self) -> Icon {
        match self {
            Self::Select => Icon::MousePointer2,
            Self::Draw(Shape::Arrow) => Icon::ArrowUpRight,
            Self::Draw(Shape::Line) => Icon::Minus,
            Self::Draw(Shape::Rectangle) => Icon::Square,
            Self::Draw(Shape::Ellipse) => Icon::Ellipse,
            Self::Freehand => Icon::Pencil,
            Self::Text => Icon::MessageSquareText,
        }
    }

    fn shortcut(self) -> &'static str {
        match self {
            Self::Select => "Select · V",
            Self::Draw(Shape::Arrow) => "Arrow · A",
            Self::Draw(Shape::Line) => "Line · L",
            Self::Draw(Shape::Rectangle) => "Rectangle · R",
            Self::Draw(Shape::Ellipse) => "Ellipse · E",
            Self::Freehand => "Freehand · P",
            Self::Text => "Text · T",
        }
    }
}

impl Ink {
    const ALL: [Self; 10] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Teal,
        Self::Blue,
        Self::Purple,
        Self::Pink,
        Self::Black,
        Self::White,
    ];
}

impl Weight {
    const ALL: [Self; 3] = [Self::Thin, Self::Medium, Self::Thick];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Ink,
    Width,
}

impl Menu {
    fn id(self) -> Id {
        Id::new(match self {
            Self::Ink => "ink",
            Self::Width => "width",
        })
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Ink(Ink),
    Width(Weight),
}

impl Choice {
    fn menu(self) -> Menu {
        match self {
            Self::Ink(_) => Menu::Ink,
            Self::Width(_) => Menu::Width,
        }
    }
}

#[derive(Default)]
pub(super) struct Toolbar {
    pub(super) tool: Tool,
    pub(super) brush: Brush,
    tools: [Option<Id>; Tool::ALL.len()],
    triggers: [Option<Id>; 2],
    choices: Vec<(Id, Choice)>,
    menu: Option<Menu>,
    popup: Option<Id>,
    return_focus: Option<Id>,
}

impl Toolbar {
    fn width_label(&self) -> &'static str {
        if self.tool == Tool::Text {
            "Text size"
        } else {
            "Stroke width"
        }
    }

    pub(super) fn focus_tool(&mut self, tool: Tool) {
        self.return_focus = Tool::ALL
            .iter()
            .position(|&candidate| candidate == tool)
            .and_then(|index| self.tools[index]);
    }

    pub(super) fn choose_tool(&mut self, tool: Tool, enabled: bool) -> bool {
        if !enabled {
            return false;
        }
        let dismissed = self.dismiss(false);
        self.return_focus = None;
        let changed = self.tool != tool;
        self.tool = tool;
        dismissed || changed
    }

    pub(super) fn dismiss(&mut self, restore_focus: bool) -> bool {
        let Some(menu) = self.menu.take() else {
            return false;
        };
        self.popup = None;
        self.return_focus = self.triggers[menu as usize].filter(|_| restore_focus);
        true
    }

    pub(super) fn outside_press(&mut self, target: Option<Id>) -> bool {
        if self.menu.is_none()
            || target.is_some_and(|id| {
                self.popup == Some(id)
                    || self.triggers.contains(&Some(id))
                    || self.choices.iter().any(|(node, _)| *node == id)
            })
        {
            return false;
        }
        self.dismiss(false)
    }

    pub(super) fn activate(&mut self, id: Id, enabled: bool) -> Option<bool> {
        if let Some(index) = self.tools.iter().position(|&node| node == Some(id)) {
            return Some(self.choose_tool(Tool::ALL[index], enabled));
        }
        let brush_enabled = enabled && self.tool != Tool::Select;
        for menu in [Menu::Ink, Menu::Width] {
            if self.triggers[menu as usize] == Some(id) {
                return Some(brush_enabled && self.toggle(menu));
            }
        }
        let &(_, choice) = self.choices.iter().find(|(node, _)| *node == id)?;
        Some(brush_enabled && self.pick(choice))
    }

    fn toggle(&mut self, menu: Menu) -> bool {
        if self.menu == Some(menu) {
            return self.dismiss(true);
        }
        self.menu = Some(menu);
        self.popup = None;
        self.return_focus = None;
        true
    }

    fn pick(&mut self, choice: Choice) -> bool {
        // another input can still target a choice from the previous frame.
        if self.menu != Some(choice.menu()) {
            return false;
        }
        match choice {
            Choice::Ink(ink) => self.brush.ink = ink,
            Choice::Width(width) => self.brush.weight = width,
        }
        self.dismiss(true)
    }

    pub(super) fn help(&self, ui: &Ui) -> &'static str {
        let focused = ui.focused().filter(|_| ui.focus_visible());
        if self.menu == Some(Menu::Ink) {
            for current in [ui.hovered(), focused].into_iter().flatten() {
                if let Some((_, Choice::Ink(ink))) =
                    self.choices.iter().find(|(id, _)| *id == current)
                {
                    return ink.name();
                }
            }
        }
        for current in [ui.hovered(), focused].into_iter().flatten() {
            if let Some(index) = self.tools.iter().position(|node| *node == Some(current)) {
                return Tool::ALL[index].shortcut();
            }
            if self.triggers[Menu::Ink as usize] == Some(current) {
                return self.brush.ink.name();
            }
            if self.triggers[Menu::Width as usize] == Some(current) {
                return self.width_label();
            }
        }
        if self.tool == Tool::Text {
            "Click to add or edit a label"
        } else {
            "Undo ⌘Z · Redo ⇧⌘Z"
        }
    }

    pub(super) fn declare(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        icons: &mut Vec<Mark>,
        title: &str,
        enabled: bool,
        keep_focus: Option<Id>,
    ) {
        if let Some(id) = self.return_focus.take() {
            ui.focus_node(id);
        }
        let row = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
            .gap(space::S4)
            .align(Align::Start, Align::Center);
        let tools = Id::new("tools");
        ui.container(tools, &row, |ui| {
            let title_box = Style::row().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("title"), &title_box, |ui| {
                ui.label_truncated(Id::new("label"), title, &styles.row_title_new);
            });
            for (index, tool) in Tool::ALL.into_iter().enumerate() {
                let label = tool.label();
                let id = Id::new(label);
                self.tools[index] = Some(ui.scoped(id));
                let look = IconButton::CONTROL.on(self.tool == tool).enabled(enabled);
                if icon_button(ui, icons, id, label, tool.icon(), look)
                    && self.choose_tool(tool, enabled)
                {
                    ui.request_frame();
                }
                if let Some(field) = keep_focus {
                    // a press on a tool leaves the keyboard with that field
                    ui.pointer_focus(id, field);
                }
            }
            self.brush_controls(ui, styles, icons, enabled && self.tool != Tool::Select);
        });
        self.declare_menu(ui, styles, tools);
    }

    fn brush_controls(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        icons: &mut Vec<Mark>,
        enabled: bool,
    ) {
        if !enabled {
            self.dismiss(false);
        }
        let ink = Menu::Ink;
        let width = Menu::Width;
        self.triggers = [Some(ui.scoped(ink.id())), Some(ui.scoped(width.id()))];
        if swatch(
            ui,
            ink.id(),
            "Ink color",
            self.brush.ink,
            self.menu == Some(ink),
            enabled,
        ) && self.toggle(ink)
        {
            ui.request_frame();
        }
        if button(
            ui,
            styles,
            Some(icons),
            width.id(),
            Button::new(Kind::Secondary, self.brush.weight.name())
                .chrome()
                .menu()
                .on(self.menu == Some(width))
                .enabled(enabled)
                .named(self.width_label()),
        ) && self.toggle(width)
        {
            ui.request_frame();
        }
    }

    fn declare_menu(&mut self, ui: &mut Ui, styles: &Styles, tools: Id) {
        self.choices.clear();
        let Some(menu) = self.menu else { return };
        let popup = Id::new("brush-popup");
        let opening = self.popup.is_none();
        let body = Id::new("body");
        let panel = Popup::MENU.panel().gap(space::S4);
        let anchor = Anchor::Node {
            id: tools,
            side: Side::Below,
            align: Align::End,
            offset: Point::new(0.0, space::S4),
        };
        ui.floating(popup, anchor, &Style::column(), |ui| {
            self.popup = Some(ui.scoped(body));
            ui.control(body, Role::None, "", &panel, |ui, _| {
                let picked = match menu {
                    Menu::Ink => self.colors(ui, opening),
                    Menu::Width => self.widths(ui, styles, opening),
                };
                if let Some(choice) = picked
                    && self.pick(choice)
                {
                    ui.request_frame();
                }
            });
        });
    }

    fn colors(&mut self, ui: &mut Ui, opening: bool) -> Option<Choice> {
        let row = Style::row().gap(space::S4);
        let mut picked = None;
        for (index, colors) in Ink::ALL.as_chunks::<5>().0.iter().enumerate() {
            ui.container(Id::new("colors").with(index as u64), &row, |ui| {
                for &ink in colors {
                    let id = Id::new(ink.name());
                    let choice = Choice::Ink(ink);
                    self.choices.push((ui.scoped(id), choice));
                    let selected = self.brush.ink == ink;
                    if selected && opening {
                        ui.focus(id);
                    }
                    if swatch(ui, id, ink.name(), ink, selected, true) {
                        picked = Some(choice);
                    }
                }
            });
        }
        picked
    }

    fn widths(&mut self, ui: &mut Ui, styles: &Styles, opening: bool) -> Option<Choice> {
        let mut picked = None;
        let width = Style::column().width(Sizing::Fixed(4.0 * height::CONTROL));
        ui.container(Id::new("widths"), &width, |ui| {
            for weight in Weight::ALL {
                let id = Id::new(weight.name());
                let choice = Choice::Width(weight);
                self.choices.push((ui.scoped(id), choice));
                let mut row = Item::new(weight.name());
                row.checked = self.brush.weight == weight;
                if row.checked && opening {
                    ui.focus(id);
                }
                if popup::item(ui, styles, &Popup::MENU, id, row) {
                    picked = Some(choice);
                }
            }
        });
        picked
    }
}

fn swatch(ui: &mut Ui, id: Id, label: &str, ink: Ink, selected: bool, enabled: bool) -> bool {
    let side = Sizing::Fixed(height::CONTROL);
    let mut button = Style::row()
        .size(side, side)
        .align(Align::Center, Align::Center)
        .radius(radius::CONTROL)
        .fill(Paint::indexed(role::FILL_1));
    if selected {
        button = button.border(1.0, Paint::indexed(role::TEXT));
    }
    let color = Style::row()
        .size(Sizing::Fixed(space::S16), Sizing::Fixed(space::S16))
        .radius(radius::BLOCK)
        .fill(Paint::Literal(ink.color()))
        .border(1.0, Paint::indexed(role::TEXT_2));
    let draw = |ui: &mut Ui| ui.container(Id::new("color"), &color, |_| {});
    if enabled {
        ui.clickable(id, Role::Button, label, &button, |ui, _| draw(ui))
            .clicked()
    } else {
        ui.group(id, Role::None, label, &button, draw);
        false
    }
}
