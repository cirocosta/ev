//! Fixed-time running-command inventories rendered through the real GPUI platform.
//! Populated cases keep four live commands among 2,000 historical shells.

use std::time::Duration;

use ev_client::{SessionShells, Shell};
use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
    px,
};

use crate::bench::{self, Case};
use crate::machine::MachineView;
use crate::theme;

pub const CASES: &[Case] = &[
    Case::new("processes.collapsed", 4_000, frames::<false, false, false>),
    Case::new("processes.narrow", 4_000, frames::<true, false, false>),
    Case::new("processes.expanded", 4_000, frames::<false, true, false>),
    Case::new(
        "processes.narrow_expanded",
        4_000,
        frames::<true, true, false>,
    ),
    Case::new("processes.empty", 2_000, frames::<false, false, true>),
    Case::new("processes.narrow_empty", 2_000, frames::<true, false, true>),
];

fn now() -> ev_protocol::Time {
    chrono::DateTime::parse_from_rfc3339("2026-01-15T12:00:00Z").unwrap()
}

fn shell(index: usize, running: bool, processes: u32) -> Shell {
    Shell {
        id: format!("shell-{index}"),
        command: "for suite in unit integration; do\n  CARGO_TARGET_DIR=/tmp/ev-view-fixture cargo test --workspace --all-features -- \"long command preview\"\ndone".into(),
        pid: 4200,
        running,
        exit_code: (!running).then_some(0),
        started: Some(now() - chrono::Duration::seconds(125)),
        processes,
        cpu_ms: 3456,
        rss: 48 * 1024 * 1024,
    }
}

fn inventory(empty: bool) -> Vec<SessionShells> {
    (0..2)
        .map(|index| {
            let mut shells: Vec<_> = (0..1000).map(|i| shell(i, false, 0)).collect();
            if !empty {
                shells.push(shell(1000, true, 1));
                // an exited leader with live group members must remain visible.
                shells.push(shell(1001, false, 2));
            }
            SessionShells {
                id: format!("session-{index}"),
                title: "Run the full workspace verification suite with a deliberately long session title".into(),
                cwd: "/workspace/ev".into(),
                status: "idle".into(),
                shells: Some(shells),
            }
        })
        .collect()
}

struct Fixture {
    machine: Entity<MachineView>,
    sessions: Vec<SessionShells>,
    width: f32,
}

impl Render for Fixture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = self.machine.update(cx, |machine, cx| {
            super::section(
                &machine.machine,
                &self.sessions,
                &machine.commands,
                now(),
                cx,
            )
        });
        div()
            .size_full()
            .bg(theme::ground())
            .text_color(theme::text())
            .child(div().w(px(self.width)).min_w_0().child(section))
    }
}

fn frames<const NARROW: bool, const EXPANDED: bool, const EMPTY: bool>(
    cx: &mut App,
) -> Vec<Duration> {
    let sessions = inventory(EMPTY);
    let machine = cx.new(|cx| {
        let mut machine = MachineView::commands_fixture(cx);
        if EXPANDED {
            for session in &sessions {
                for shell in super::live_shells(session) {
                    machine
                        .commands
                        .toggle(session.id.clone(), shell.id.clone());
                }
            }
        }
        machine
    });
    let view = cx.new(|_| Fixture {
        machine,
        sessions,
        // the machine page has 32px padding on each side of a 320px viewport.
        width: if NARROW { 256. } else { theme::MEASURE },
    });
    let window = bench::window(cx, |_, _| view.clone());
    bench::draw(cx, window);
    let samples = (0..60)
        .map(|_| {
            view.update(cx, |_, cx| cx.notify());
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_is_filtered_in_populated_and_empty_fixtures() {
        let sessions = inventory(false);
        assert_eq!(
            sessions
                .iter()
                .flat_map(|s| s.shells.iter().flatten())
                .count(),
            2004
        );
        assert_eq!(super::super::count(&sessions), 4);
        assert_eq!(super::super::count(&inventory(true)), 0);
        assert_eq!(
            super::super::elapsed(&shell(1000, true, 1), now()),
            "2m 5s elapsed"
        );
    }
}
