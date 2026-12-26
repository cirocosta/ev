//! Local work that would otherwise be lost on Quit. This dialog borrows the
//! retained reader state; it never opens a reader or asks a provider.

use std::sync::Arc;

use ev_draw::geom::Point;
use ev_host::Event;
use ev_ui::{Align, Anchor, Edges, Id, Sizing, Style, Ui};

use super::{
    PullTarget,
    act::{Act, RecoveryStamp},
};
use crate::{
    app::Desk,
    chrome::{
        controls::{Button, Kind, button},
        page_shell::typed,
        popup::{self, Popup},
    },
    theme::{Styles, Type, role, space},
    views::Body,
};

#[derive(Clone, Copy)]
enum Owner {
    View(u64),
    Parked(u64),
}

#[derive(PartialEq, Eq)]
struct Witness {
    machine: Arc<str>,
    root: String,
    target: PullTarget,
    stamp: RecoveryStamp,
}

pub(crate) struct Recovery {
    owner: Owner,
    opening: u64,
    focus_back: Option<Id>,
    shown: Option<Witness>,
    modal: Option<Id>,
    opened: bool,
    generation: u64,
}

impl Recovery {
    pub(crate) fn take_opened(&mut self) -> bool {
        std::mem::take(&mut self.opened)
    }

    pub(crate) fn owns(&self, geometry: ev_ui::Geometry<'_>, target: Option<Id>) -> bool {
        let mut node = target.and_then(|id| geometry.get(id));
        while let Some(at) = node {
            if Some(at.id()) == self.modal {
                return true;
            }
            node = at.parent().and_then(|parent| geometry.node(parent));
        }
        false
    }
}

pub(crate) fn interactive(event: &Event) -> bool {
    matches!(
        event,
        Event::Pointer(_)
            | Event::Scroll(_)
            | Event::Magnify(_)
            | Event::Key(_)
            | Event::Text(..)
            | Event::FilesDropped { .. }
            | Event::FilesHover { .. }
            | Event::FilesLeft
            | Event::Semantic { .. }
    )
}

impl Desk {
    fn recovery_entry(&self, owner: Owner) -> Option<(Witness, &Act)> {
        let (machine, root, target, act) = match owner {
            Owner::View(serial) => {
                let Body::Review(review) = &self.views.get(serial)?.body else {
                    return None;
                };
                let pull = review.pull.as_ref()?;
                (&review.machine, &review.root, pull.target(), &pull.act)
            }
            Owner::Parked(serial) => {
                let draft = self
                    .pull_drafts
                    .iter()
                    .find(|draft| draft.serial == serial)?;
                (
                    &draft.machine,
                    &draft.root,
                    draft.target.clone(),
                    &draft.act,
                )
            }
        };
        act.blocks_quit().then(|| {
            (
                Witness {
                    machine: Arc::clone(machine),
                    root: root.clone(),
                    target,
                    stamp: act.recovery_stamp(),
                },
                act,
            )
        })
    }

    pub(crate) fn prompt_pull_recovery(&mut self) -> bool {
        let owner = self
            .views
            .iter()
            .find_map(|view| {
                let Body::Review(review) = &view.body else {
                    return None;
                };
                review
                    .pull
                    .as_ref()
                    .is_some_and(|pull| pull.act.blocks_quit())
                    .then_some(Owner::View(view.serial))
            })
            .or_else(|| {
                self.pull_drafts
                    .iter()
                    .find(|draft| draft.act.blocks_quit())
                    .map(|draft| Owner::Parked(draft.serial))
            });
        let Some(owner) = owner else { return false };
        self.pull_recovery = Some(Recovery {
            owner,
            opening: self.views.next_serial(),
            focus_back: self.focused.at,
            shown: None,
            modal: None,
            opened: true,
            generation: 0,
        });
        self.again = true;
        true
    }

    fn discard_pull_recovery(&mut self, owner: Owner, witness: &Witness) -> bool {
        if !self
            .recovery_entry(owner)
            .is_some_and(|(current, _)| current == *witness)
        {
            return false;
        }
        match owner {
            Owner::View(serial) => self
                .views
                .review_mut(serial)
                .and_then(|review| review.pull.as_mut())
                .is_some_and(|pull| pull.act.discard_recovery(&witness.stamp)),
            Owner::Parked(serial) => {
                let Some(at) = self
                    .pull_drafts
                    .iter()
                    .position(|draft| draft.serial == serial)
                else {
                    return false;
                };
                self.pull_drafts.remove(at);
                true
            }
        }
    }

    fn close_pull_recovery(&mut self, focus_back: Option<Id>) {
        self.restore_to = focus_back;
        self.restore_focus = true;
        self.again = true;
    }

    pub(crate) fn declare_pull_recovery(&mut self, ui: &mut Ui) {
        let Some(mut recovery) = self.pull_recovery.take() else {
            return;
        };
        let Some((current, act)) = self.recovery_entry(recovery.owner) else {
            self.notify("Pull request work has settled. Quit again when ready.".into());
            self.close_pull_recovery(recovery.focus_back);
            return;
        };
        let modal = Id::new("quit-pull-recovery").with(recovery.opening);
        recovery.modal = Some(ui.scoped(modal));
        let same = recovery.shown.as_ref() == Some(&current);
        if !same {
            recovery.generation += 1;
        }
        let action = dialog(
            ui,
            &self.styles,
            modal,
            &current,
            act,
            recovery.shown.is_none(),
            recovery.generation,
        );
        match action {
            Some(Action::Keep) => {
                self.close_pull_recovery(recovery.focus_back);
                return;
            }
            Some(Action::CopyDraft) if same => ui.clipboard_set(act.draft_text()),
            Some(Action::CopyReceipt) if same => {
                if let Some(receipt) = act.receipt() {
                    // Deliberately omit the live route and any authority.
                    let details = serde_json::json!({
                        "machine": receipt.scope.machine.as_ref(),
                        "repository": {
                            "host": host(&receipt.scope.repository),
                            "owner": &receipt.scope.repository.owner,
                            "name": &receipt.scope.repository.name,
                        },
                        "status": receipt.status,
                        "write": receipt.write,
                    });
                    ui.clipboard_set(&details.to_string());
                }
            }
            Some(Action::Discard)
                if same && self.discard_pull_recovery(recovery.owner, &current) =>
            {
                self.notify("Local pull request work discarded. Quit again when ready.".into());
                self.close_pull_recovery(recovery.focus_back);
                return;
            }
            _ => {}
        }
        recovery.shown = Some(current);
        self.pull_recovery = Some(recovery);
    }
}

#[derive(Clone, Copy)]
enum Action {
    Keep,
    CopyDraft,
    CopyReceipt,
    Discard,
}

/// Only the host and port identify the repository here. In particular,
/// a remote URL can contain credentials or a sensitive query; never copy it.
fn host(repo: &ev_protocol::git_review::GitHubRepository) -> String {
    url::Url::parse(&repo.web_url)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?;
            Some(
                url.port()
                    .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")),
            )
        })
        .unwrap_or_else(|| "unknown host".into())
}

fn preview(text: &str) -> (&str, bool) {
    let mut lines = 0;
    for (n, (at, ch)) in text.char_indices().enumerate() {
        if ch == '\n' {
            lines += 1;
        }
        if n == 240 || lines == 5 {
            return (&text[..at], true);
        }
    }
    (text, false)
}

#[allow(clippy::too_many_lines)] // one local modal declaration
fn dialog(
    ui: &mut Ui,
    styles: &Styles,
    modal: Id,
    witness: &Witness,
    act: &Act,
    focus: bool,
    generation: u64,
) -> Option<Action> {
    let window = ui.input().size;
    let root = Style::column().size(Sizing::Fixed(window.w), Sizing::Fixed(window.h));
    let covering = root.align(Align::Center, Align::Center);
    let title = "Unfinished pull request work";
    let mut out = None;
    let width = (window.w - 32.0).clamp(1.0, 480.0);
    let height = (window.h - 32.0).max(1.0);
    let label = witness.target.repository.as_ref().map_or_else(
        || {
            format!(
                "{} · unknown repository · #{}",
                witness.machine, witness.target.number
            )
        },
        |repo| {
            format!(
                "{} · {}/{}/{} · #{}",
                witness.machine,
                host(repo),
                repo.owner,
                repo.name,
                witness.target.number
            )
        },
    );
    ui.modal(modal, Anchor::Window { x: Align::Start, y: Align::Start, offset: Point::default() }, &root, |ui| {
        let panel = Popup::PALETTE.panel().size(Sizing::Fixed(width), Sizing::fit(0.0, height)).padding(Edges::all(space::S12));
        let shown = popup::backdrop(ui, "Dismiss recovery dialog", &covering, title, &panel, |ui| {
            let body = Style::column().size(Sizing::GROW, Sizing::fit(0.0, (height - 24.0).max(1.0))).gap(space::S8);
            ui.scroll(Id::new("recovery-scroll"), &body, |ui| {
                let content = Style::column().size(Sizing::GROW, Sizing::FIT).gap(space::S8);
                ui.container(Id::new("content"), &content, |ui| {
                    ui.label(Id::new("title"), title, &typed(styles, Type::TITLE, role::TEXT), true);
                    ui.label(Id::new("target"), &label, &styles.ui, true);
                    ui.label(Id::new("checkout"), &format!("Checkout: {}", witness.root), &styles.label, true);
                    ui.label(Id::new("warning"), "This work is held only in this window. Copy it or explicitly discard it before quitting.", &styles.ui, true);
                    if !act.draft_text().is_empty() {
                        let (shown, cut) = preview(act.draft_text());
                        ui.label(Id::new("account"), "Draft account unknown", &styles.label, true);
                        ui.label(Id::new("draft"), shown, &styles.ui, true);
                        if cut { ui.label(Id::new("cut"), "Preview shortened. Copy draft copies all text.", &styles.small, true); }
                        if button(ui, styles, None, Id::new("copy-draft").with(generation), Button::new(Kind::Secondary, "Copy draft")) {
                            out = Some(Action::CopyDraft);
                        }
                    }
                    if let Some(receipt) = act.receipt() {
                        let label = format!("{} · {}/{}/{} · #{} · account {} · operation {}", receipt.scope.machine, host(&receipt.scope.repository), receipt.scope.repository.owner, receipt.scope.repository.name, receipt.write.number, receipt.write.expected_login.as_deref().unwrap_or("unknown"), receipt.write.id);
                        ui.label(Id::new("receipt"), &label, &styles.ui, true);
                        ui.label(Id::new("receipt-status"), receipt.status, &styles.ui, true);
                        ui.label(Id::new("receipt-warning"), "Discarding local work does not undo a sent operation. Check the provider yourself before trying it again.", &styles.small, true);
                        if button(ui, styles, None, Id::new("copy-receipt").with(generation), Button::new(Kind::Secondary, "Copy operation details")) {
                            out = Some(Action::CopyReceipt);
                        }
                    }
                    if focus && ui.focus_requests_allowed() { ui.focus(Id::new("keep")); }
                    if button(ui, styles, None, Id::new("keep"), Button::new(Kind::Secondary, "Keep working")) { out = Some(Action::Keep); }
                    if button(ui, styles, None, Id::new("discard").with(generation), Button::new(Kind::Danger, "Discard local work")) { out = Some(Action::Discard); }
                });
            });
        });
        if shown.scrim.clicked() { out = Some(Action::Keep); }
    });
    if ui.dismissed(modal) {
        out = Some(Action::Keep);
    }
    out
}
