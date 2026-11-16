//! The model and effort pickers of the control row, as the old viewer's
//! `pickers`, `model_menu` and `effort_menu` (`ev-view/src/composer.rs`)
//! and its `pick_model`, `change` and `picked` (`session/composing.rs`).
//!
//! A pick is **staged**: it sends nothing. The footer shows the staged
//! value at once, and the next send issues `Command::Configure` with only
//! the parts that differ from the session's settings, then the
//! `Submit`. An accepted send clears the pick; a failed one keeps it.
//!
//! The lists come from `Hub::models`. The snapshot carries the session's
//! model and effort but not its provider, so the provider the session
//! runs on is taken to be the first one whose models list its model.
//!
//! Home uses the same pickers before a session exists, with more: a
//! third picker for the permission mode (the composer has none: a
//! session keeps the mode it starts with), the models of a provider that
//! cannot run listed with why and not offered, menus that open below the
//! row (which sits near the top of the page), and triggers that are
//! disabled while the page waits for the server.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState};
use ev_live::{Command, Models};
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Ui};

use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::metrics;
use crate::icons::Mark;
use crate::theme::{Styles, role};

/// Which picker is open.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Which {
    Model,
    Effort,
    /// Home's permission mode.
    Permission,
}

/// The permission modes a server accepts
/// (`ev_protocol::valid_permissions`), with what each row says of it.
pub const PERMISSIONS: [(&str, &str); 3] = [
    ("ask", "Asks before each effect"),
    ("full-access", "Runs every tool without asking"),
    ("read-only", "Refuses every effect"),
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
        let efforts = models.efforts_of(provider);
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
    /// The menus open below the triggers instead of above.
    pub below: bool,
    /// The triggers take no input (Home while the server prepares the
    /// session its picks went into).
    pub disabled: bool,
}

impl Facts<'_> {
    fn model_label(&self) -> &str {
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

    fn effort_label(&self) -> &str {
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

fn trigger_id(which: Which) -> Id {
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
        trigger(ui, styles, open, which, label, !facts.disabled, marks);
        if *focus == Some(which) {
            *focus = None;
            ui.focus(trigger_id(which));
        }
        menu(ui, styles, open, which, facts, &mut out);
    }
    out
}

/// A picker's trigger: a ghost menu button (the `ui` role, a 12-point
/// chevron, the pressed fill while its menu is open). Its box hangs a
/// reading bleed before the label, so the first trigger's label is on
/// the box's text edge.
fn trigger(
    ui: &mut Ui,
    styles: &Styles,
    open: &mut Option<Which>,
    which: Which,
    label: &str,
    enabled: bool,
    marks: &mut Vec<Mark>,
) {
    let is_open = *open == Some(which);
    let id = trigger_id(which);
    let scoped = ui.scoped(id);
    let spec = Button::new(Kind::Ghost, label)
        .menu()
        .on(is_open)
        .enabled(enabled);
    if button(ui, styles, Some(marks), id, spec) {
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
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let panel = Style::column()
        .size(Sizing::fit(metrics::MENU_MIN, f32::INFINITY), Sizing::FIT)
        .fill(raised)
        .border(1.0, border)
        .radius(8.0)
        .padding(Edges::xy(0.0, 4.0));
    let (side, dy) = if facts.below {
        (Side::Below, 4.0)
    } else {
        (Side::Above, -4.0)
    };
    let at = Anchor::Node {
        id: trigger,
        side,
        align: Align::Start,
        offset: ev_draw::geom::Point::new(0.0, dy),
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
    let header = TextStyle {
        paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
        ..styles.control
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
        let head = Style::row().size(Sizing::GROW, Sizing::FIT).padding(Edges {
            left: 12.0,
            top: 8.0,
            right: 12.0,
            bottom: 4.0,
        });
        ui.container(Id::new("head").with(row), &head, |ui| {
            ui.label(Id::new("l"), provider_label(&provider.name), &header, false);
        });
        let blocked = facts
            .blocked
            .iter()
            .find(|(name, _)| *name == provider.name)
            .map(|(_, why)| why.as_str());
        for model in &provider.models {
            row += 1;
            if let Some(why) = blocked {
                // listed, so the reader learns why, and not offered
                refused(ui, styles, row, model, why);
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
    for (at, effort) in models.efforts_of(&provider).iter().enumerate() {
        if item(ui, styles, at as u64, effort, effort == current) {
            out.effort = Some(effort.clone());
            chosen = true;
        }
    }
    chosen
}

fn permission_rows(ui: &mut Ui, styles: &Styles, facts: &Facts, out: &mut Out) -> bool {
    let current = facts.permission.map_or("", Permission::current);
    let says = TextStyle {
        paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
        ..styles.control
    };
    let mut chosen = false;
    for (at, (mode, what)) in PERMISSIONS.iter().enumerate() {
        let outer = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(metrics::MENU_ROW))
            .padding(Edges::xy(4.0, 0.0));
        let style = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(metrics::MENU_ROW))
            .padding(Edges::xy(12.0, 0.0))
            .gap(8.0)
            .radius(6.0)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("mode-box").with(at as u64), &outer, |ui| {
            let r = ui.clickable(
                Id::new("mode").with(at as u64),
                Role::MenuItem,
                mode,
                &style,
                |ui, _| {
                    ui.label(Id::new("l"), mode, &styles.body, false);
                    let text = Style::row()
                        .size(Sizing::GROW, Sizing::FIT)
                        .align(Align::Start, Align::Center);
                    ui.container(Id::new("says"), &text, |ui| {
                        ui.label_truncated(Id::new("d"), what, &says);
                    });
                    if *mode == current {
                        let accent = TextStyle {
                            paint: Paint::indexed(ev_ui::slot::ACCENT),
                            ..styles.control
                        };
                        ui.label(Id::new("check"), "\u{2713}", &accent, false);
                    }
                },
            );
            if r.clicked() {
                out.permission = Some((*mode).to_owned());
                chosen = true;
            }
        });
    }
    chosen
}

/// A row of a menu that cannot be picked: the model and why, on one row,
/// in the faintest text tone.
fn refused(ui: &mut Ui, styles: &Styles, at: u64, label: &str, why: &str) {
    let faint = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..styles.body
    };
    let reason = TextStyle {
        paint: Paint::indexed(role::TEXT_3),
        ..styles.control
    };
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(metrics::MENU_ROW))
        .padding(Edges::xy(4.0, 0.0));
    let style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(metrics::MENU_ROW))
        .padding(Edges::xy(12.0, 0.0))
        .gap(8.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("item-box").with(at), &outer, |ui| {
        ui.group(
            Id::new("item").with(at),
            Role::MenuItem,
            label,
            &style,
            |ui| {
                ui.label(Id::new("l"), label, &faint, false);
                let text = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .align(Align::End, Align::Center);
                ui.container(Id::new("why"), &text, |ui| {
                    ui.label_truncated(Id::new("d"), why, &reason);
                });
            },
        );
    });
}

/// A row of a menu: 28 points tall, 4 in from the edges, a check on the
/// current one. A floating layer paints above the icons, so the check is
/// a glyph of the font.
fn item(ui: &mut Ui, styles: &Styles, at: u64, label: &str, current: bool) -> bool {
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(metrics::MENU_ROW))
        .padding(Edges::xy(4.0, 0.0));
    let style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(metrics::MENU_ROW))
        .padding(Edges::xy(12.0, 0.0))
        .gap(8.0)
        .radius(6.0)
        .align(Align::Start, Align::Center);
    let mut clicked = false;
    ui.container(Id::new("item-box").with(at), &outer, |ui| {
        clicked = ui
            .clickable(
                Id::new("item").with(at),
                Role::MenuItem,
                label,
                &style,
                |ui, _| {
                    let text = Style::row()
                        .size(Sizing::GROW, Sizing::FIT)
                        .align(Align::Start, Align::Center);
                    ui.container(Id::new("text"), &text, |ui| {
                        ui.label_truncated(Id::new("l"), label, &styles.body);
                    });
                    if current {
                        let accent = TextStyle {
                            paint: Paint::indexed(ev_ui::slot::ACCENT),
                            ..styles.control
                        };
                        ui.label(Id::new("check"), "\u{2713}", &accent, false);
                    }
                },
            )
            .clicked();
    });
    clicked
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
                },
                Provider {
                    name: "claude".into(),
                    models: vec!["opus".into()],
                    efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
                },
            ],
        }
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
            below: false,
            disabled: false,
        };
        assert_eq!(f.model_label(), "Server default model");
        assert_eq!(f.effort_label(), "Default effort");
    }
}
