//! The placement menu of a project's "New session" row: Auto first, then
//! each machine with a checkout of the project, and greyed, those where a
//! session cannot start. The choices come from the last listing, so the
//! menu opens without asking any server.

use gpui::{
    AnyElement, Context, FontWeight, Pixels, Point, SharedString, anchored, deferred, div,
    prelude::*, px,
};

use super::Root;
use super::card::META;
use super::listing::project_name;
use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::inspector::tilde;
use crate::placement::{self, Choice};
use crate::theme;

const MENU_WIDTH: f32 = 380.;

impl Root {
    /// Places every project again from the last listing and the
    /// reader's choices.
    pub(super) fn replace(&mut self) {
        // the sidebar may be hidden when the empty pane next needs these facts.
        self.facts.borrow_mut().take();
        if let Ok(machines) = &self.machines {
            self.placements = placement::all(machines, &self.prefs.projects);
        }
    }

    /// Opens the placement menu of `project` where the pointer is.
    pub(super) fn open_placing(
        &mut self,
        project: String,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.card = None;
        self.card_hovered = false;
        self.placing = Some((project, at));
        cx.notify();
    }

    /// The row's chevron, with the machine Auto picks beside it, both
    /// shown under the pointer.
    pub(super) fn place_button(
        key: &str,
        project: String,
        target: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .ml_auto()
            .flex()
            .items_center()
            .gap_1()
            .invisible()
            .group_hover("new-row", gpui::StyleRefinement::visible)
            .children(target.map(|m| div().text_color(theme::faint()).child(m)))
            .child(
                clickable(gpui::ElementId::Name(format!("place/{key}").into()))
                    .h(px(18.))
                    .px_0p5()
                    .flex()
                    .items_center()
                    .rounded_sm()
                    .hover(|h| h.bg(theme::hover()))
                    .on_click(cx.listener(move |root, e: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if !e.standard_click() {
                            return;
                        }
                        root.open_placing(project.clone(), e.position(), cx);
                    }))
                    .child(icons::icon(Icon::ChevronDown, 11., theme::faint())),
            )
            .into_any_element()
    }

    /// Starts a session of `project` where the reader chose, `None` for
    /// Auto, and remembers the choice as a soft preference.
    fn choose(&mut self, project: &str, machine: Option<&str>, cx: &mut Context<Self>) {
        self.placing = None;
        if self.prefs.choose(project, machine) {
            self.replace();
            if let Some(snapshot) = self.prefs.snapshot() {
                cx.background_executor()
                    .spawn(async move { crate::record::save(snapshot) })
                    .detach();
            }
        }
        let Some(placed) = self.placements.projects.get(project) else {
            return;
        };
        let target = match machine {
            Some(m) => placed.choices.iter().find(|c| c.machine == m),
            None => placed.auto(),
        };
        let Some((machine, cwd)) = target
            .filter(|c| c.usable())
            .map(|c| (c.machine.clone(), c.cwd.clone().unwrap_or_default()))
        else {
            return;
        };
        self.start_project(project, Some(&machine), cwd, cx);
    }

    /// The placement menu, where the pointer opened it.
    pub(super) fn placing_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (project, at) = self.placing.clone()?;
        let placed = self.placements.projects.get(&project)?;
        let auto = placed.auto();
        let auto_label = match auto {
            Some(c) => format!("Auto ({})", c.machine),
            None => "Auto".into(),
        };
        let auto_hint = match auto {
            Some(c) => c.why,
            None => "no machine online has a checkout",
        };
        let key = project.clone();
        let auto_row = menu_row(format!("placing/{project}/auto"), auto.is_some())
            .when(auto.is_some(), |row| {
                row.on_click(cx.listener(move |root, e: &gpui::ClickEvent, _, cx| {
                    if !e.standard_click() {
                        return;
                    }
                    root.choose(&key, None, cx);
                }))
            })
            .child(icons::icon(Icon::Server, 13., theme::muted()))
            .child(div().flex_1().truncate().child(auto_label))
            .child(faint(auto_hint));
        let menu = div()
            .id("placing-menu")
            .occlude()
            .w(px(MENU_WIDTH))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .text_size(px(13.))
            .text_color(theme::text())
            .on_mouse_down_out(cx.listener(|root, _, _, cx| {
                root.placing = None;
                cx.notify();
            }))
            .child(
                div()
                    .px_3()
                    .pt_1()
                    .pb_1p5()
                    .text_size(px(META))
                    .text_color(theme::faint())
                    .child(format!("New session in {}", project_name(&project))),
            )
            .child(auto_row)
            .child(div().my_1().h(px(1.)).bg(theme::border()))
            .children(
                placed
                    .choices
                    .iter()
                    .enumerate()
                    .map(|(i, c)| Self::choice_row(&project, c, i == 0 && auto.is_some(), cx)),
            );
        Some(
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    /// A machine of the menu: its name, its checkout, and its load, with
    /// a faint word on why Auto picked it or not.
    fn choice_row(project: &str, c: &Choice, picked: bool, cx: &mut Context<Self>) -> AnyElement {
        let usable = c.usable();
        let (key, machine) = (project.to_string(), c.machine.clone());
        let path = c.project.as_ref().map_or_else(
            || c.cwd.as_deref().map(tilde).unwrap_or_default(),
            |p| format!("{}: {} ({})", p.alias, p.repository, p.base_branch),
        );
        let mut detail: Vec<String> = Vec::new();
        if let Some(load) = c.load.filter(|_| c.online) {
            detail.push(format!("load {load:.2}"));
        }
        // the Auto row already says why it picked its machine.
        if !c.why.is_empty() && !picked {
            detail.push(c.why.to_string());
        }
        menu_row(format!("placing/{project}/{}", c.machine), usable)
            .when(usable, |row| {
                row.on_click(cx.listener(move |root, e: &gpui::ClickEvent, _, cx| {
                    if !e.standard_click() {
                        return;
                    }
                    root.choose(&key, Some(&machine), cx);
                }))
            })
            .when(!usable, |row| row.opacity(0.45))
            .child(
                div().w(px(13.)).flex_none().children(
                    c.preferred
                        .then(|| icons::icon(Icon::Check, 12., theme::muted())),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child(c.machine.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(META))
                    .text_color(theme::faint())
                    .child(path),
            )
            .child(faint(detail.join(" \u{b7} ")))
            .into_any_element()
    }
}

fn menu_row(id: String, usable: bool) -> gpui::Stateful<gpui::Div> {
    let row = div()
        .id(gpui::ElementId::Name(id.into()))
        .h(px(26.))
        .mx_1()
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(5.));
    if usable {
        row.cursor_pointer().hover(|b| b.bg(theme::hover()))
    } else {
        row
    }
}

fn faint(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex_none()
        .text_size(px(META))
        .text_color(theme::faint())
        .child(text.into())
}
