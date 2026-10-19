//! A quiet inventory of live shell work, grouped by its owning session.

use std::collections::HashSet;

use ev_client::{SessionShells, Shell};
use gpui::{Context, Div, IntoElement, ParentElement, Styled, div, prelude::*, px};

use crate::cards::{chevron, clickable};
use crate::machine::MachineView;
use crate::projects::{heading, note};
use crate::session::{OpenSession, short};
use crate::theme;

/// Only disclosure state lives here; the report remains the inventory.
#[derive(Default)]
pub struct Expanded(HashSet<(String, String)>);

impl Expanded {
    pub fn toggle(&mut self, session: String, shell: String) {
        let key = (session, shell);
        if !self.0.remove(&key) {
            self.0.insert(key);
        }
    }

    pub fn contains(&self, session: &str, shell: &str) -> bool {
        self.0.contains(&(session.to_string(), shell.to_string()))
    }

    pub fn retain(&mut self, sessions: &[SessionShells]) {
        self.0.retain(|(session, shell)| {
            sessions
                .iter()
                .any(|s| s.id == *session && live_shells(s).any(|command| command.id == *shell))
        });
    }
}

fn live(shell: &Shell) -> bool {
    shell.running || shell.processes > 0
}

fn live_shells(session: &SessionShells) -> impl Iterator<Item = &Shell> {
    session.shells.iter().flatten().filter(|shell| live(shell))
}

fn count(sessions: &[SessionShells]) -> usize {
    sessions.iter().flat_map(live_shells).count()
}

/// Command previews never introduce another visual row, even for scripts.
fn preview(command: &str) -> String {
    let text = command.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        "Shell command".into()
    } else {
        text
    }
}

fn title(session: &SessionShells) -> String {
    session
        .title
        .lines()
        .find(|line| !line.trim().is_empty())
        .map_or_else(
            || format!("Session {}", short(&session.id)),
            |line| line.trim().to_string(),
        )
}

fn elapsed(shell: &Shell, now: ev_protocol::Time) -> String {
    shell.started.map_or_else(String::new, |started| {
        format!(
            "{} elapsed",
            theme::duration((now - started).num_milliseconds())
        )
    })
}

pub fn section(
    machine: &str,
    sessions: &[SessionShells],
    expanded: &Expanded,
    now: ev_protocol::Time,
    cx: &mut Context<MachineView>,
) -> Div {
    let total = count(sessions);
    let mut body = div().min_w_0().flex().flex_col().gap_3().child(heading(
        "Running commands",
        if total == 0 {
            String::new()
        } else {
            format!("{total} active")
        },
    ));
    if total == 0 {
        return body.child(note("No commands running"));
    }
    let mut groups = div().min_w_0().flex().flex_col().gap_4();
    for session in sessions.iter().filter(|s| live_shells(s).next().is_some()) {
        let mut group = div()
            .min_w_0()
            .flex()
            .flex_col()
            .child(session_row(machine, session, cx));
        for shell in live_shells(session) {
            let open = expanded.contains(&session.id, &shell.id);
            group = group.child(shell_row(session, shell, open, now, cx));
        }
        groups = groups.child(group);
    }
    body = body.child(groups);
    body
}

fn session_row(
    machine: &str,
    session: &SessionShells,
    cx: &mut Context<MachineView>,
) -> impl IntoElement {
    let request = OpenSession {
        machine: machine.to_string(),
        session: session.id.clone(),
    };
    clickable(gpui::ElementId::Name(
        format!("command-session/{}", session.id).into(),
    ))
    .min_w_0()
    .flex()
    .items_center()
    .gap_3()
    .px_2()
    .py_1p5()
    .rounded_md()
    .text_sm()
    .hover(|row| row.bg(theme::hover()))
    .on_click(cx.listener(move |_, _, _, cx| cx.emit(request.clone())))
    .child(div().flex_1().min_w_0().truncate().child(title(session)))
    .child(
        div()
            .flex_none()
            .text_xs()
            .text_color(theme::faint())
            .child("Open session"),
    )
}

fn shell_row(
    session: &SessionShells,
    shell: &Shell,
    open: bool,
    now: ev_protocol::Time,
    cx: &mut Context<MachineView>,
) -> Div {
    let session_id = session.id.clone();
    let shell_id = shell.id.clone();
    let mut row = clickable(gpui::ElementId::Name(
        format!("command/{session_id}/{shell_id}").into(),
    ))
    .min_w_0()
    .flex()
    .items_center()
    .gap_2()
    .px_2()
    .py_2()
    .rounded_md()
    .hover(|row| row.bg(theme::hover()))
    .on_click(cx.listener(move |this, _, _, cx| {
        this.commands.toggle(session_id.clone(), shell_id.clone());
        cx.notify();
    }))
    .child(chevron(open))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_family(theme::MONO)
            .text_xs()
            .text_color(theme::muted())
            .child(preview(&shell.command)),
    );
    row = row.child(
        div()
            .flex_none()
            .text_xs()
            .text_color(theme::faint())
            .child(elapsed(shell, now)),
    );
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .child(row)
        .children((!shell.running).then(|| {
            div()
                .ml(px(30.))
                .mb_1()
                .text_xs()
                .text_color(theme::muted())
                .child("Background processes remain")
        }))
        .children(open.then(|| detail(session, shell, cx)))
}

fn detail(session: &SessionShells, shell: &Shell, cx: &mut Context<MachineView>) -> Div {
    let mut facts = vec![format!(
        "{} {}",
        if shell.running { "PID" } else { "Original PID" },
        shell.pid
    )];
    if shell.processes > 0 {
        facts.push(format!("{} memory", theme::bytes(shell.rss)));
        facts.push(format!(
            "{} CPU time",
            theme::duration(i64::try_from(shell.cpu_ms).unwrap_or(i64::MAX))
        ));
        facts.push(format!("{} live in group", shell.processes));
    }
    if !shell.running {
        facts.push(shell.exit_code.map_or_else(
            || "Command exited".into(),
            |code| format!("Command exited {code}"),
        ));
    }
    let session_id = session.id.clone();
    let open_session = clickable(gpui::ElementId::Name(
        format!("command-open/{}/{}", session.id, shell.id).into(),
    ))
    .text_xs()
    .text_color(theme::muted())
    .hover(|link| link.text_color(theme::accent()))
    .on_click(cx.listener(move |this, _, _, cx| {
        cx.emit(OpenSession {
            machine: this.machine.clone(),
            session: session_id.clone(),
        });
    }))
    .child("View full command and output in session");
    div()
        .min_w_0()
        .ml(px(23.))
        .mr_2()
        .mb_2()
        .pl_3()
        .border_l_1()
        .border_color(theme::border())
        .flex()
        .flex_col()
        .gap_2()
        .py_2()
        .child(
            div()
                .text_xs()
                .text_color(theme::faint())
                .child("Command preview"),
        )
        .child(
            div()
                .id(gpui::ElementId::Name(
                    format!("command-detail/{}/{}", session.id, shell.id).into(),
                ))
                .max_h(px(160.))
                .max_w_full()
                .overflow_x_scroll()
                .overflow_y_scroll()
                .font_family(theme::MONO)
                .text_xs()
                .text_color(theme::muted())
                .child(shell.command.clone()),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme::faint())
                .child(facts.join(" · ")),
        )
        .child(open_session)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(id: &str, running: bool, processes: u32, exit_code: Option<i32>) -> Shell {
        Shell {
            id: id.into(),
            command: "make test".into(),
            pid: 42,
            running,
            exit_code,
            started: None,
            processes,
            cpu_ms: 0,
            rss: 0,
        }
    }

    fn session(id: &str, shells: Vec<Shell>) -> SessionShells {
        SessionShells {
            id: id.into(),
            title: String::new(),
            cwd: String::new(),
            status: "idle".into(),
            shells: Some(shells),
        }
    }

    #[test]
    fn inventory_keeps_live_groups_not_command_history() {
        let sessions = vec![
            session(
                "first",
                vec![
                    shell("done", false, 0, Some(0)),
                    shell("failed", false, 0, Some(1)),
                    shell("running", true, 0, None),
                    shell("background", false, 2, Some(0)),
                ],
            ),
            session("finished", vec![shell("done", false, 0, Some(101))]),
            SessionShells {
                shells: None,
                ..session("unreported", vec![])
            },
        ];
        assert_eq!(count(&sessions), 2);
        let groups: Vec<_> = sessions
            .iter()
            .filter(|s| live_shells(s).next().is_some())
            .map(|s| {
                (
                    s.id.as_str(),
                    live_shells(s).map(|s| s.id.as_str()).collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(groups, vec![("first", vec!["running", "background"])]);
    }

    #[test]
    fn preview_contains_scripts_on_one_line_without_losing_unicode() {
        assert_eq!(
            preview(" \n\tuv run '界'\r\n  echo done\t"),
            "uv run '界' echo done"
        );
        assert_eq!(preview(" \n\t"), "Shell command");
        let mut s = session("1234567890abcdef", vec![]);
        s.title = "\n  \n  Fix overflow\nmore context".into();
        assert_eq!(title(&s), "Fix overflow");
        s.title = " \n\t".into();
        assert_eq!(title(&s), format!("Session {}", short(&s.id)));
    }

    #[test]
    fn elapsed_handles_unknown_and_future_start_times() {
        let now = chrono::Utc::now().fixed_offset();
        let mut s = shell("one", true, 1, None);
        assert_eq!(elapsed(&s, now), "");
        s.started = Some(now + chrono::Duration::seconds(30));
        assert_eq!(elapsed(&s, now), "0.0s elapsed");
        s.started = Some(now - chrono::Duration::seconds(125));
        assert_eq!(elapsed(&s, now), "2m 5s elapsed");
    }

    #[test]
    fn disclosure_is_scoped_by_session_and_pruned_when_work_finishes() {
        let mut expanded = Expanded::default();
        expanded.toggle("first".into(), "sh1".into());
        expanded.toggle("second".into(), "sh1".into());
        expanded.toggle("first".into(), "sh2".into());
        expanded.toggle("first".into(), "sh2".into());
        assert!(!expanded.contains("first", "sh2"));
        expanded.retain(&[
            session("first", vec![shell("sh1", false, 0, Some(0))]),
            session("second", vec![shell("sh1", false, 1, Some(0))]),
        ]);
        assert!(!expanded.contains("first", "sh1"));
        assert!(expanded.contains("second", "sh1"));
        expanded.retain(&[]);
        assert!(expanded.0.is_empty());
    }
}

#[cfg(feature = "perf")]
pub mod perf;
