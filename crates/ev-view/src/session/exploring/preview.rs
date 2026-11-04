//! Offline native fixtures for file and machine visibility screenshots.
use ev_gui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Window, WindowBounds, WindowOptions, div, px, size,
};
use ev_protocol::{DirectoryListing, Event, FileEntry};
use serde_json::{Value, json};

use super::SessionView;
use crate::theme;

pub(crate) fn open(cx: &mut App, machine: bool) {
    let mut panes = crate::layout::Panes::default();
    panes.sidebar_open = false;
    panes.inspector = 380.;
    cx.set_global(panes);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1180.), px(780.)),
                cx,
            ))),
            show: true,
            focus: true,
            ..Default::default()
        },
        |window, cx| {
            theme::set_appearance(window.appearance());
            let content = if machine {
                ev_gui::AnyView::from(cx.new(crate::machine::MachineView::health_fixture))
            } else {
                ev_gui::AnyView::from(session(cx))
            };
            cx.new(|_| Preview { content })
        },
    )
    .expect("open synthetic visibility preview");
    cx.activate(true);
}

struct Preview {
    content: ev_gui::AnyView,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .text_color(theme::text())
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .text_xs()
                    .text_color(theme::muted())
                    .border_b_1()
                    .border_color(theme::border())
                    .child("Visibility preview · synthetic data · no server connected"),
            )
            .child(div().flex_1().min_h_0().child(self.content.clone()))
    }
}

fn listing(path: &str, entries: &[(&str, bool, &str)]) -> DirectoryListing {
    DirectoryListing {
        path: path.into(),
        entries: entries
            .iter()
            .map(|(name, directory, status)| FileEntry {
                name: (*name).into(),
                directory: *directory,
                git_status: (*status).into(),
            })
            .collect(),
        truncated: false,
        git_deferred: false,
    }
}

fn session(cx: &mut App) -> Entity<SessionView> {
    let view = super::super::perf::session_view(cx, &events());
    view.update(cx, |view, cx| {
        let explorer = &mut view.exploring;
        explorer.files = true;
        explorer.expanded.insert("src".into());
        explorer.selected = Some("src/session.rs".into());
        explorer.cache.insert(
            String::new(),
            Ok(listing(
                "",
                &[
                    ("docs", true, ""),
                    ("src", true, "M"),
                    ("Cargo.toml", false, ""),
                    ("README.md", false, ""),
                ],
            )),
        );
        explorer.cache.insert(
            "src".into(),
            Ok(listing(
                "src",
                &[
                    ("app.rs", false, ""),
                    ("file_tree.rs", false, ""),
                    ("layout.rs", false, ""),
                    ("session.rs", false, "M"),
                    ("theme.rs", false, ""),
                    ("tools.rs", false, ""),
                ],
            )),
        );
        explorer.changed();
        let head = SOURCE
            .replace("32", "16")
            .replace("        publish_update();\n", "")
            .replace(
                "    notify_view();\n",
                "    notify_view();\n    legacy_refresh();\n",
            );
        view.show_file_with_git_head("src/session.rs", SOURCE.into(), Some(head), cx);
        cx.notify();
    });
    view
}

const SOURCE: &str = "// Synthetic source for native visual verification.\nuse std::collections::HashMap;\n\nconst READ_LIMIT: usize = 32;\n\npub struct Session {\n    reads: HashMap<String, usize>,\n}\n\nimpl Session {\n    pub fn observed_read(&mut self, path: &str) {\n        let count = self.reads.entry(path.into()).or_default();\n        *count += 1;\n        publish_update();\n    }\n}\n\nfn refresh() {\n    notify_view();\n}\n\n// Green numbers: added lines.\n// Amber numbers: modified lines.\n// Red gutter marker: deleted lines.\n// Read activity never colors editor lines.\n";

fn events() -> Vec<Event> {
    let mut values = vec![
        json!({"type":"session","session":{"id":"visibility-preview","cwd":"/synthetic/visibility","settings":{"model":"synthetic"}}}),
    ];
    for turn in 1..=4 {
        values.push(json!({"type":"turn.start","turn_start":{"id":format!("turn-{turn}")}}));
        for (path, count) in [
            ("src/layout.rs", usize::from(turn == 1)),
            ("src/session.rs", 2),
            ("src/theme.rs", usize::from(turn <= 3)),
        ] {
            for index in 0..count {
                let id = format!("{turn}-{path}-{index}");
                values.push(json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":id,"name":"read_file","arguments":{"path":path}}]}}));
                values.push(json!({"type":"message","message":{"role":"tool","tool_call_id":id,"text":"synthetic read","facts":{"read":{"path":path,"start":8,"end":20,"total":25}}}}));
            }
        }
        values.push(
            json!({"type":"turn.end","turn_end":{"id":format!("turn-{turn}"),"status":"done"}}),
        );
    }
    values
        .into_iter()
        .enumerate()
        .map(|(index, mut value): (usize, Value)| {
            value["seq"] = json!(index + 1);
            value["time"] = json!("2026-10-20T12:00:00Z");
            serde_json::from_value(value).expect("valid synthetic visibility event")
        })
        .collect()
}
