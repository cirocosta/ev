//! The shell processes of a machine: each session's background commands
//! and what they cost.

use ev_client::{SessionShells, Shell};
use gpui::{AnyElement, Context, Div, IntoElement, ParentElement, Styled, div, prelude::*, px};

use crate::cards::clickable;
use crate::machine::MachineView;
use crate::projects::{cell, cell_flex, header_row, heading, note, table_row};
use crate::session::{OpenSession, short};
use crate::theme;

/// The machine page's processes section: each session that keeps shells,
/// then a row per shell. Clicking a session opens it.
pub fn section(
    machine: &str,
    sessions: &[SessionShells],
    now: ev_protocol::Time,
    cx: &mut Context<MachineView>,
) -> Div {
    let running = sessions
        .iter()
        .flat_map(|s| s.shells.iter().flatten())
        .filter(|s| s.running)
        .count();
    let detail = if running == 0 {
        String::new()
    } else {
        format!("{running} running")
    };
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(heading("Processes", detail))
        .child(table(machine, sessions, now, cx))
}

fn table(
    machine: &str,
    sessions: &[SessionShells],
    now: ev_protocol::Time,
    cx: &mut Context<MachineView>,
) -> Div {
    if sessions.is_empty() {
        return note("No session keeps a shell");
    }
    let mut rows = div().flex().flex_col().child(
        header_row()
            .child(cell_flex("Command"))
            .child(cell(64., "Pid"))
            .child(cell(120., "State"))
            .child(cell(64., "CPU").text_right())
            .child(cell(72., "Memory").text_right())
            .child(cell(56., "Started").text_right()),
    );
    for s in sessions {
        rows = rows.child(session_row(machine, s, cx));
        for shell in s.shells.as_deref().unwrap_or_default() {
            rows = rows.child(shell_row(shell, now));
        }
    }
    rows
}

/// A session's line over its shells; it opens the transcript.
fn session_row(machine: &str, s: &SessionShells, cx: &mut Context<MachineView>) -> AnyElement {
    let request = OpenSession {
        machine: machine.to_string(),
        session: s.id.clone(),
    };
    let title = if s.title.is_empty() {
        "No input yet".to_string()
    } else {
        s.title.lines().next().unwrap_or_default().to_string()
    };
    let running = s.status == "running";
    clickable(gpui::ElementId::Name(
        format!("shell-session/{}", s.id).into(),
    ))
    .mt_3()
    .h(px(26.))
    .px_2()
    .mx(px(-8.))
    .flex()
    .items_center()
    .rounded_md()
    .text_sm()
    .hover(|h| h.bg(theme::hover()))
    .on_click(cx.listener(move |_, _, _, cx| cx.emit(request.clone())))
    .child(
        div()
            .w(px(14.))
            .flex_none()
            .child(div().size(px(6.)).rounded_full().bg(if running {
                theme::accent()
            } else {
                theme::faint()
            })),
    )
    .child(div().min_w_0().truncate().child(title))
    .child(
        div()
            .ml_2()
            .flex_none()
            .text_xs()
            .text_color(theme::faint())
            .child(format!("{} · {}", s.status, short(&s.id))),
    )
    .into_any_element()
}

fn shell_row(shell: &Shell, now: ev_protocol::Time) -> Div {
    let state = match (shell.running, shell.exit_code) {
        (true, _) => "running".to_string(),
        (false, Some(code)) => format!("exited {code}"),
        (false, None) => "exited".to_string(),
    };
    // a group can outlive its command, for example a job it put in the
    // background.
    let state = if !shell.running && shell.processes > 0 {
        format!("{state} · {} left", shell.processes)
    } else {
        state
    };
    let live = shell.processes > 0;
    let usage = |text: String| {
        if live { text } else { String::new() }
    };
    table_row()
        .text_color(if shell.running {
            theme::text()
        } else {
            theme::muted()
        })
        .child(
            cell_flex(shell.command.clone())
                .pl(px(14.))
                .font_family(theme::MONO)
                .text_xs(),
        )
        .child(
            cell(64., shell.pid.to_string())
                .font_family(theme::MONO)
                .text_xs()
                .text_color(theme::faint()),
        )
        .child(cell(120., state))
        .child(cell(64., usage(theme::duration(cpu_ms(shell)))).text_right())
        .child(cell(72., usage(theme::bytes(shell.rss))).text_right())
        .child(
            cell(
                56.,
                shell
                    .started
                    .map(|t| theme::ago(t, now))
                    .unwrap_or_default(),
            )
            .text_right()
            .text_color(theme::faint()),
        )
}

fn cpu_ms(shell: &Shell) -> i64 {
    i64::try_from(shell.cpu_ms).unwrap_or(i64::MAX)
}
