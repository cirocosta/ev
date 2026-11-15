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

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState};
use ev_live::{Command, Models};
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Ui};

use crate::chrome::metrics;
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, slots};

/// Which picker is open.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Which {
    Model,
    Effort,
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
}

/// What the reader picked in a frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// A model of a provider.
    pub model: Option<(String, String)>,
    pub effort: Option<String>,
}

fn trigger_id(which: Which) -> Id {
    match which {
        Which::Model => Id::new("picker-model"),
        Which::Effort => Id::new("picker-effort"),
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
    for (at, which) in [Which::Model, Which::Effort].into_iter().enumerate() {
        if at > 0 {
            ui.spacer(Sizing::Fixed(metrics::PICKER_GAP), Sizing::Fixed(1.0));
        }
        let label = match which {
            Which::Model => facts.model_label(),
            Which::Effort => facts.effort_label(),
        };
        trigger(ui, styles, open, which, label, marks);
        if *focus == Some(which) {
            *focus = None;
            ui.focus(trigger_id(which));
        }
        menu(ui, styles, open, which, facts, &mut out);
    }
    out
}

/// A picker's trigger: quiet text and a chevron.
fn trigger(
    ui: &mut Ui,
    styles: &Styles,
    open: &mut Option<Which>,
    which: Which,
    label: &str,
    marks: &mut Vec<Mark>,
) {
    let is_open = *open == Some(which);
    let mut style = Style::row()
        .padding(Edges::xy(0.0, 2.0))
        .gap(4.0)
        .radius(6.0)
        .align(Align::Start, Align::Center);
    if is_open {
        style = style.fill(Paint::indexed(ev_ui::slot::HOVER));
    }
    let id = trigger_id(which);
    let scoped = ui.scoped(id);
    let r = ui.clickable(id, Role::Button, label, &style, |ui, _| {
        ui.label(Id::new("l"), label, &styles.control_muted, false);
        marks.push(Mark {
            id: ui.scoped(Id::new("chevron")),
            icon: Icon::ChevronDown,
            size: 11.0,
            slot: slots::FAINT,
        });
        let chevron = Style::row().size(Sizing::Fixed(11.0), Sizing::Fixed(11.0));
        ui.container(Id::new("chevron"), &chevron, |_| {});
    });
    if r.clicked() {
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
    let Some(models) = facts.models else {
        // no list yet (it was just asked for, or the server did not
        // answer): the menu opens when it arrives
        return;
    };
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let panel = Style::column()
        .size(Sizing::fit(metrics::MENU_MIN, f32::INFINITY), Sizing::FIT)
        .fill(raised)
        .border(1.0, border)
        .radius(8.0)
        .padding(Edges::xy(0.0, 4.0));
    let at = Anchor::Node {
        id: trigger,
        side: Side::Above,
        align: Align::Start,
        offset: ev_draw::geom::Point::new(0.0, -4.0),
    };
    let mut chosen = false;
    ui.floating(Id::new("menu").with(which as u64), at, &panel, |ui| {
        let list = Style::column()
            .size(Sizing::GROW, Sizing::fit(0.0, metrics::MENU_MAX))
            .clip();
        ui.scroll(Id::new("list"), &list, |ui| match which {
            Which::Model => chosen = model_rows(ui, styles, models, facts, out),
            Which::Effort => chosen = effort_rows(ui, styles, models, facts, out),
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
        for model in &provider.models {
            row += 1;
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
        };
        assert_eq!(f.model_label(), "Server default model");
        assert_eq!(f.effort_label(), "Default effort");
    }
}
