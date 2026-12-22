//! The model and effort pickers of the control row, as the old viewer's
//! `pickers`, `model_menu` and `effort_menu` (`ev-view/src/composer.rs`)
//! and its `pick_model`, `change` and `picked` (`session/composing.rs`).
//!
//! A pick is **staged**: it sends nothing. Home shows the staged
//! value at once on Home; session slash choices confirm above the input.
//! The next send issues `Command::Configure` with only
//! the parts that differ from the session's settings, then the
//! `Submit`. An accepted send clears the pick; a failed one keeps it.
//!
//! The lists come from `Hub::models`. Sessions keep their authoritative
//! provider with model and effort; Home may infer a provider for defaults
//! that name only a model.
//!
//! Home uses the same pickers before a session exists, with more: a
//! third picker for the permission mode (the composer has none: a
//! session keeps the mode it starts with), the models of a provider that
//! cannot run listed with why and not offered, menus that open above the
//! row, and triggers that are disabled while the page waits for the server.

use ev_host::{Event, Key, KeyState};
use ev_live::{Command, Models};
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Ui};

use crate::chrome::metrics;
use crate::chrome::popup::{self, Item, Popup};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, space};

/// Which picker is open.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Which {
    Model,
    Effort,
    /// Home's permission mode.
    Permission,
}

/// The permission modes a server accepts
/// (`ev_protocol::valid_permissions`), with the name the trigger and the
/// menu show for each, and what its row says of it.
pub const PERMISSIONS: [(&str, &str, &str); 3] = [
    ("ask", "Ask first", "Asks before each effect"),
    (
        "full-access",
        "Full access",
        "Runs every tool without asking",
    ),
    ("read-only", "Read-only", "Refuses every effect"),
];

/// Home's permission picker: the mode picked, and the server's default.
#[derive(Copy, Clone, Debug)]
pub struct Permission<'a> {
    /// Empty: not picked.
    pub picked: &'a str,
    /// Empty: the server has not said.
    pub default: &'a str,
}

impl<'a> Permission<'a> {
    fn current(self) -> &'a str {
        if self.picked.is_empty() {
            self.default
        } else {
            self.picked
        }
    }
}

/// What the reader picked for the next message; an empty part is not
/// picked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Staged {
    pub provider: String,
    pub model: String,
    pub effort: String,
}

impl Staged {
    /// Nothing is picked.
    pub fn is_empty(&self) -> bool {
        self.provider.is_empty() && self.model.is_empty() && self.effort.is_empty()
    }

    /// Picks `model` of `provider`. An effort the provider does not offer
    /// becomes "low", or the provider's first.
    pub fn pick_model(&mut self, models: &Models, provider: &str, model: &str, effort_now: &str) {
        let effort = if self.effort.is_empty() {
            effort_now
        } else {
            &self.effort
        };
        let efforts = models.efforts_for(provider, model);
        if !efforts.is_empty() && !efforts.iter().any(|e| e == effort) {
            let first = efforts
                .iter()
                .find(|e| e.as_str() == "low")
                .unwrap_or(&efforts[0]);
            first.clone_into(&mut self.effort);
        }
        provider.clone_into(&mut self.provider);
        model.clone_into(&mut self.model);
    }
}

impl Staged {
    /// Drops a pick that `models` no longer offers: a model no provider
    /// lists clears the model and its effort, and an effort the model no
    /// longer takes clears the effort, so the server's default applies.
    pub fn reconcile(&mut self, models: &Models) {
        if !self.model.is_empty() {
            let listed = models.providers.iter().any(|p| {
                (self.provider.is_empty() || p.name == self.provider)
                    && p.models.contains(&self.model)
            });
            if !listed {
                *self = Self::default();
                return;
            }
        }
        if !self.effort.is_empty() && !self.model.is_empty() {
            let efforts = models.efforts_for(&self.provider, &self.model);
            if !efforts.is_empty() && !efforts.contains(&self.effort) {
                self.effort.clear();
            }
        }
    }
}

/// The provider whose models list `model`, or Codex when the lists name
/// none (an older server's historical empty name).
pub fn provider_of(models: Option<&Models>, model: &str) -> String {
    models
        .and_then(|m| {
            m.providers
                .iter()
                .find(|p| p.models.iter().any(|x| x == model))
        })
        .map_or_else(String::new, |p| p.name.clone())
}

/// What the next send changes: the staged parts that differ from the
/// session's settings. A provider that differs brings its model with it.
pub fn change(staged: &Staged, provider: &str, model: &str, effort: &str) -> Option<Command> {
    let differs = |pick: &str, now: &str| {
        if pick.is_empty() || pick == now {
            String::new()
        } else {
            pick.to_owned()
        }
    };
    let new_provider = differs(&staged.provider, provider);
    let new_model = if new_provider.is_empty() {
        differs(&staged.model, model)
    } else {
        staged.model.clone()
    };
    let new_effort = differs(&staged.effort, effort);
    (!(new_provider.is_empty() && new_model.is_empty() && new_effort.is_empty())).then_some(
        Command::Configure {
            provider: new_provider,
            model: new_model,
            effort: new_effort,
        },
    )
}

/// The name a provider has in the menu.
pub fn provider_label(provider: &str) -> &str {
    match provider {
        "codex" => "Codex",
        "ai-model-router" => "AI Model Router",
        "openrouter" => "OpenRouter",
        "claude" => "Claude",
        other => other,
    }
}

/// What the pickers show and the lists behind them.
pub struct Facts<'a> {
    pub models: Option<&'a Models>,
    pub staged: &'a Staged,
    /// The session's own model and effort.
    pub model: &'a str,
    pub effort: &'a str,
    /// The providers that cannot run a turn, by name, with why: their
    /// models are listed and cannot be picked.
    pub blocked: &'a [(String, String)],
    /// Home's permission picker, after the other two.
    pub permission: Option<Permission<'a>>,
    /// The triggers take no input (Home while the server prepares the
    /// session its picks went into).
    pub disabled: bool,
    /// Trigger labels may shrink while their complete names remain accessible.
    pub truncate: bool,
}

impl Facts<'_> {
    pub(crate) fn model_label(&self) -> &str {
        let m = if self.staged.model.is_empty() {
            self.model
        } else {
            &self.staged.model
        };
        if m.is_empty() {
            "Server default model"
        } else {
            m
        }
    }

    pub(crate) fn effort_label(&self) -> &str {
        let e = if self.staged.effort.is_empty() {
            self.effort
        } else {
            &self.staged.effort
        };
        if e.is_empty() { "Default effort" } else { e }
    }

    fn permission_label(&self) -> &'static str {
        match self.permission.map(Permission::current) {
            Some("ask") => "Permissions: ask",
            Some("full-access") => "Permissions: full-access",
            Some("read-only") => "Permissions: read-only",
            _ => "Default permissions",
        }
    }
}

/// What the reader picked in a frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// A model of a provider.
    pub model: Option<(String, String)>,
    pub effort: Option<String>,
    /// A permission mode.
    pub permission: Option<String>,
}

pub(crate) fn trigger_id(which: Which) -> Id {
    match which {
        Which::Model => Id::new("picker-model"),
        Which::Effort => Id::new("picker-effort"),
        Which::Permission => Id::new("picker-permission"),
    }
}

/// Declares the two triggers, and the open menu above its trigger.
pub fn show(
    ui: &mut Ui,
    styles: &Styles,
    open: &mut Option<Which>,
    focus: &mut Option<Which>,
    facts: &Facts,
    marks: &mut Vec<Mark>,
) -> Out {
    let mut out = Out::default();
    if facts.disabled {
        *open = None;
    }
    // the ghost buttons' own padding parts the triggers
    let shown = if facts.permission.is_some() { 3 } else { 2 };
    for which in [Which::Model, Which::Effort, Which::Permission]
        .into_iter()
        .take(shown)
    {
        let label = match which {
            Which::Model => facts.model_label(),
            Which::Effort => facts.effort_label(),
            Which::Permission => facts.permission_label(),
        };
        trigger(ui, styles, open, which, label, facts, marks);
        if *focus == Some(which) {
            *focus = None;
            ui.focus(trigger_id(which));
        }
        menu(ui, styles, open, which, facts, &mut out);
    }
    out
}

/// A picker's trigger, quiet in the composer's footer: its value in the
/// second ink with a small chevron, the fill only under the pointer or
/// while its menu is open. The effort leads with the brain; full access
/// says so in the danger ink. The accessible name stays the whole label.
fn trigger(
    ui: &mut Ui,
    styles: &Styles,
    open: &mut Option<Which>,
    which: Which,
    label: &str,
    facts: &Facts,
    marks: &mut Vec<Mark>,
) {
    use crate::theme::{height, icon, radius, role};
    let is_open = *open == Some(which);
    let id = trigger_id(which);
    let scoped = ui.scoped(id);
    let (shown, lead, ink) = match (which, label) {
        (Which::Permission, "Permissions: full-access") => ("Full access", None, role::DANGER),
        (Which::Permission, "Permissions: ask") => ("Ask first", None, role::TEXT_2),
        (Which::Permission, "Permissions: read-only") => ("Read-only", None, role::TEXT_2),
        (Which::Effort, _) => (label, Some(Icon::Brain), role::TEXT_2),
        _ => (label, None, role::TEXT_2),
    };
    let ink = if facts.disabled { role::TEXT_3 } else { ink };
    let mut look = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::SMALL))
        .padding(Edges::xy(space::S8, 0.0))
        .gap(space::S4)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if is_open {
        look = look.fill(ev_draw::color::Paint::indexed(role::FILL_2));
    } else if ui.hovered() == Some(scoped) && !facts.disabled {
        look = look.fill(ev_draw::color::Paint::indexed(role::FILL_1));
    }
    let text = styles.label.with_paint(ev_draw::color::Paint::indexed(ink));
    let draw = |ui: &mut Ui, marks: &mut Vec<Mark>| {
        if let Some(lead) = lead {
            crate::icons::declare(ui, marks, Id::new("lead"), lead, icon::SMALL, ink);
        }
        if facts.truncate {
            ui.label_truncated(Id::new("l"), shown, &text);
        } else {
            ui.label(Id::new("l"), shown, &text, false);
        }
        crate::icons::declare(
            ui,
            marks,
            Id::new("chevron"),
            Icon::ChevronDown,
            icon::SMALL,
            role::TEXT_3,
        );
    };
    let clicked = if facts.disabled {
        ui.group(id, Role::Button, label, &look, |ui| draw(ui, marks));
        false
    } else {
        ui.control(id, Role::Button, label, &look, |ui, _| draw(ui, marks))
            .clicked()
    };
    if clicked {
        *open = if is_open { None } else { Some(which) };
    }
    // Escape on the trigger closes the menu
    let escaped = is_open
        && ui.events().any(|e| {
            e.target == Some(scoped)
                && matches!(&e.event, Event::Key(k) if k.state == KeyState::Down && k.key == Key::Escape)
        });
    if escaped {
        *open = None;
    }
}

/// The open menu, a floating layer above its trigger.
fn menu(
    ui: &mut Ui,
    styles: &Styles,
    open: &mut Option<Which>,
    which: Which,
    facts: &Facts,
    out: &mut Out,
) {
    if *open != Some(which) {
        return;
    }
    let trigger = trigger_id(which);
    if ui.pressed_outside(trigger) {
        *open = None;
        return;
    }
    // the permission modes are known without asking
    let models = match (facts.models, which) {
        (Some(models), _) => Some(models),
        (None, Which::Permission) => None,
        // no list yet (it was just asked for, or the server did not
        // answer): the menu opens when it arrives
        (None, _) => return,
    };
    let panel = Popup::MENU
        .panel()
        .size(Sizing::fit(metrics::MENU_MIN, f32::INFINITY), Sizing::FIT);
    let at = Anchor::Node {
        id: trigger,
        side: Side::Above,
        align: Align::Start,
        offset: ev_draw::geom::Point::new(0.0, -space::S4),
    };
    let mut chosen = false;
    ui.floating(Id::new("menu").with(which as u64), at, &panel, |ui| {
        let list = Style::column()
            .size(Sizing::GROW, Sizing::fit(0.0, metrics::MENU_MAX))
            .clip();
        ui.scroll(Id::new("list"), &list, |ui| match (which, models) {
            (Which::Model, Some(models)) => chosen = model_rows(ui, styles, models, facts, out),
            (Which::Effort, Some(models)) => chosen = effort_rows(ui, styles, models, facts, out),
            (Which::Permission, _) => chosen = permission_rows(ui, styles, facts, out),
            (_, None) => {}
        });
    });
    if chosen {
        *open = None;
    }
}

fn model_rows(ui: &mut Ui, styles: &Styles, models: &Models, facts: &Facts, out: &mut Out) -> bool {
    let current_provider = if facts.staged.provider.is_empty() {
        provider_of(Some(models), facts.model)
    } else {
        facts.staged.provider.clone()
    };
    let current_model = if facts.staged.model.is_empty() {
        facts.model
    } else {
        &facts.staged.model
    };
    let mut row = 0u64;
    let mut chosen = false;
    if models.providers.is_empty() {
        for model in &models.models {
            row += 1;
            let on = *model == current_model;
            if item(ui, styles, row, model, on) {
                out.model = Some((String::new(), model.clone()));
                chosen = true;
            }
        }
        return chosen;
    }
    for provider in models.providers.iter().filter(|p| !p.models.is_empty()) {
        let head = Id::new("head").with(row);
        Popup::MENU.section(ui, styles, head, provider_label(&provider.name));
        let blocked = facts
            .blocked
            .iter()
            .find(|(name, _)| *name == provider.name)
            .map(|(_, why)| why.as_str());
        if let Some(why) = blocked {
            reason(ui, styles, Id::new("why").with(row), why);
        }
        for model in &provider.models {
            row += 1;
            if blocked.is_some() {
                // listed, so the reader learns what is missing, and not offered
                refused(ui, styles, row, model);
                continue;
            }
            let on = provider.name == current_provider && model == current_model;
            if item(ui, styles, row, model, on) {
                out.model = Some((provider.name.clone(), model.clone()));
                chosen = true;
            }
        }
    }
    chosen
}

fn effort_rows(
    ui: &mut Ui,
    styles: &Styles,
    models: &Models,
    facts: &Facts,
    out: &mut Out,
) -> bool {
    let provider = if facts.staged.provider.is_empty() {
        provider_of(Some(models), facts.model)
    } else {
        facts.staged.provider.clone()
    };
    let current = if facts.staged.effort.is_empty() {
        facts.effort
    } else {
        &facts.staged.effort
    };
    let mut chosen = false;
    let model = if facts.staged.model.is_empty() {
        facts.model
    } else {
        &facts.staged.model
    };
    for (at, effort) in models.efforts_for(&provider, model).iter().enumerate() {
        if item(ui, styles, at as u64, effort, effort == current) {
            out.effort = Some(effort.clone());
            chosen = true;
        }
    }
    chosen
}

fn permission_rows(ui: &mut Ui, styles: &Styles, facts: &Facts, out: &mut Out) -> bool {
    let current = facts.permission.map_or("", Permission::current);
    let mut chosen = false;
    for (at, (mode, name, what)) in PERMISSIONS.iter().enumerate() {
        // the mode, what it allows at the right, a check on the current one
        let row = Item {
            aside: what,
            checked: *mode == current,
            ..Item::new(name)
        };
        if popup::item(
            ui,
            styles,
            &Popup::MENU,
            Id::new("mode").with(at as u64),
            row,
        ) {
            out.permission = Some((*mode).to_owned());
            chosen = true;
        }
    }
    chosen
}

/// Why no model of a provider can run, once, under the provider's name.
fn reason(ui: &mut Ui, styles: &Styles, id: Id, why: &str) {
    let popup = &Popup::MENU;
    let line = Style::column()
        .size(Sizing::fit(0.0, metrics::REASON_MAX), Sizing::FIT)
        .padding(Edges {
            left: popup.inset,
            right: popup.inset,
            top: 0.0,
            bottom: space::S4,
        });
    let text = styles
        .small
        .with_paint(ev_draw::color::Paint::indexed(crate::theme::role::TEXT_2));
    ui.group(id, Role::Group, why, &line, |ui| {
        ui.label(Id::new("l"), brief(why), &text, true);
    });
}

/// The server's reason in a menu's words. It names routes and variables,
/// which the provider's page in Settings explains.
fn brief(why: &str) -> &str {
    if why.contains("has no API key") {
        "No API key. Add one in Settings."
    } else if why.starts_with("use claude auth status") {
        "Login not confirmed. Run claude auth status."
    } else {
        why
    }
}

/// A row of a menu that cannot be picked, in the faint ink.
fn refused(ui: &mut Ui, styles: &Styles, at: u64, label: &str) {
    let row = Item {
        enabled: false,
        ..Item::new(label)
    };
    popup::item(ui, styles, &Popup::MENU, Id::new("item").with(at), row);
}

/// A row of a menu: the popup's row, a check on the current one.
fn item(ui: &mut Ui, styles: &Styles, at: u64, label: &str, current: bool) -> bool {
    let row = Item {
        checked: current,
        ..Item::new(label)
    };
    popup::item(ui, styles, &Popup::MENU, Id::new("item").with(at), row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_live::Provider;

    fn models() -> Models {
        Models {
            models: vec![],
            efforts: vec![
                "minimal".into(),
                "low".into(),
                "medium".into(),
                "high".into(),
            ],
            providers: vec![
                Provider {
                    name: "codex".into(),
                    models: vec!["gpt-a".into(), "gpt-b".into()],
                    efforts: None,
                    ..Default::default()
                },
                Provider {
                    name: "claude".into(),
                    models: vec!["opus".into()],
                    efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
                    ..Default::default()
                },
            ],
        }
    }

    #[test]
    fn restored_picks_drop_what_the_machine_no_longer_offers() {
        let pick = |provider: &str, model: &str, effort: &str| Staged {
            provider: provider.into(),
            model: model.into(),
            effort: effort.into(),
        };
        let mut gone = pick("codex", "gpt-gone", "high");
        gone.reconcile(&models());
        assert!(gone.is_empty(), "{gone:?}");
        let mut kept = pick("codex", "gpt-b", "high");
        kept.reconcile(&models());
        assert_eq!(kept, pick("codex", "gpt-b", "high"));
        // the model stays; an effort it no longer takes goes
        let mut effort = pick("claude", "opus", "minimal");
        effort.reconcile(&models());
        assert_eq!(effort, pick("claude", "opus", ""));
    }

    #[test]
    fn only_the_parts_that_differ_are_sent() {
        let mut s = Staged::default();
        assert_eq!(change(&s, "codex", "gpt-a", "high"), None);
        s.effort = "low".into();
        assert_eq!(
            change(&s, "codex", "gpt-a", "high"),
            Some(Command::Configure {
                provider: String::new(),
                model: String::new(),
                effort: "low".into()
            })
        );
        // the same as now: nothing
        s.effort = "high".into();
        assert_eq!(change(&s, "codex", "gpt-a", "high"), None);
        s.model = "gpt-b".into();
        s.provider = "codex".into();
        assert_eq!(
            change(&s, "codex", "gpt-a", "high"),
            Some(Command::Configure {
                provider: String::new(),
                model: "gpt-b".into(),
                effort: String::new()
            })
        );
    }

    #[test]
    fn a_new_provider_brings_its_model() {
        let m = models();
        let mut s = Staged::default();
        s.pick_model(&m, "claude", "opus", "minimal");
        // "minimal" is not an effort of claude: low is
        assert_eq!(s.effort, "low");
        assert_eq!(
            change(&s, "codex", "gpt-a", "minimal"),
            Some(Command::Configure {
                provider: "claude".into(),
                model: "opus".into(),
                effort: "low".into()
            })
        );
    }

    #[test]
    fn the_session_provider_is_the_one_that_lists_its_model() {
        let m = models();
        assert_eq!(provider_of(Some(&m), "opus"), "claude");
        assert_eq!(provider_of(Some(&m), "unknown"), "");
        assert_eq!(provider_of(None, "opus"), "");
    }

    #[test]
    fn labels_fall_back_to_the_product_words() {
        let staged = Staged::default();
        let f = Facts {
            models: None,
            staged: &staged,
            model: "",
            effort: "",
            blocked: &[],
            permission: None,
            disabled: false,
            truncate: false,
        };
        assert_eq!(f.model_label(), "Server default model");
        assert_eq!(f.effort_label(), "Default effort");
    }
}
