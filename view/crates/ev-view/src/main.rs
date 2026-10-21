//! ev-view: a native viewer for ev sessions.

mod activity;
mod attention;
#[cfg(feature = "perf")]
mod bench;
mod border;
mod cards;
mod changes;
mod cli;
mod commands;
mod comments;
mod composer;
mod crumbs;
mod diagram;
mod dictation;
mod diff;
mod directory_session;
mod dump;
mod editor;
mod feed;
mod file_editor;
mod file_preview;
mod flame;
mod goal;
mod icons;
mod images;
mod inspector;
mod jev;
mod layout;
mod machine;
mod mark;
mod markdown;
mod memory;
mod notify;
mod perf;
mod placement;
mod processes;
mod project_manager;
mod projects;
mod question;
mod record;
mod refs;
mod review;
mod root;
mod routines;
mod selection;
mod session;
mod settings;
mod skills;
mod subagent;
mod summary;
mod svg;
mod theme;
mod timeline;
mod tools;
mod voice;

use gpui::{
    App, Application, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, actions, point, prelude::*, px, size,
};

actions!(ev_view, [Quit]);

const USAGE: &str = "usage: ev-view [open [--local] SESSION | settings | sessions | dump FILE | dump --live SESSION]";

fn main() {
    perf::started();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => open_window(None, false),
        ["open", session] if !session.starts_with('-') => open_window(
            Some(root::OpenTarget::Cluster((*session).to_string())),
            false,
        ),
        ["open", "--local", session] if full_session_id(session) => {
            open_window(Some(root::OpenTarget::Local((*session).to_string())), false);
        }
        ["settings"] => open_window(None, true),
        ["sessions"] => exit_on_error(cli::sessions()),
        ["dump", "--live", session] => exit_on_error(cli::dump(session, true)),
        ["dump", path] => exit_on_error(cli::dump(path, false)),
        #[cfg(feature = "perf")]
        ["perf", rest @ ..] => {
            let rest: Vec<String> = rest.iter().map(|s| (*s).to_string()).collect();
            Application::new()
                .with_assets(icons::Assets)
                .run(move |cx: &mut App| {
                    setup(cx);
                    bench::main(&rest, cx);
                });
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

/// A client of no server, for tests.
#[cfg(test)]
pub fn bench_client() -> ev_client::Client {
    ev_client::Client::new(
        ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
        "ev-view-test",
    )
}

fn exit_on_error(result: Result<(), String>) {
    if let Err(err) = result {
        eprintln!("ev-view: {err}");
        std::process::exit(1);
    }
}

/// Loads what every window draws with.
fn setup(cx: &mut App) {
    perf::startup("app");
    let fonts = theme::FONTS
        .iter()
        .map(|font| std::borrow::Cow::Borrowed(*font))
        .collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("ev-view: fonts: {err}");
    }
    perf::startup("fonts");
    markdown::use_text_system(cx.text_system().clone());
    cx.set_global(layout::Panes::load());
}

fn full_session_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn open_window(open: Option<root::OpenTarget>, settings_only: bool) {
    // the first listing is on its way while the app starts.
    let mut feed = (!settings_only).then(feed::machines);
    Application::new()
        .with_assets(icons::Assets)
        .run(move |cx: &mut App| {
            setup(cx);
            // with another window in front, Quit still keeps file drafts.
            cx.on_action(|_: &Quit, cx| {
                if !root::keep_drafts(cx) {
                    settings::quit(cx);
                }
            });
            cx.on_action(|_: &settings::OpenSettings, cx| settings::open(cx));
            cx.on_action(|_: &layout::ToggleInspector, cx| {
                layout::Panes::toggle(cx);
                layout::Panes::save(cx);
            });
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-,", settings::OpenSettings, None),
                KeyBinding::new("cmd-j", root::NextNeedingYou, None),
                KeyBinding::new("ctrl-tab", root::NextTab, None),
                KeyBinding::new("ctrl-shift-tab", root::PreviousTab, None),
                KeyBinding::new("cmd-shift-c", session::ToggleChanges, None),
                KeyBinding::new("cmd-shift-i", layout::ToggleInspector, None),
                KeyBinding::new("cmd-shift-v", voice::ToggleVoice, None),
            ]);
            cx.bind_keys(editor::bindings());
            cx.bind_keys(file_editor::bindings());
            if settings_only {
                cx.set_menus(menus());
                settings::open(cx);
                cx.activate(true);
                return;
            }
            let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("ev-view".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(16.), px(16.))),
                    }),
                    ..Default::default()
                },
                |window, cx| {
                    theme::set_appearance(window.appearance());
                    window
                        .observe_window_appearance(|window, _| {
                            theme::set_appearance(window.appearance());
                            window.refresh();
                        })
                        .detach();
                    let root =
                        cx.new(|cx| root::Root::new(open, feed.take().expect("one window"), cx));
                    root.update(cx, |root, cx| root.watch_window(window, cx));
                    window.focus(&root.read(cx).focus);
                    root
                },
            )
            .expect("open the window");
            perf::startup("window");
            // the menus cost a frame's time, so they come after the first.
            cx.set_menus(menus());
            cx.activate(true);
        });
}

/// The menu bar.
fn menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "ev-view".into(),
            items: vec![
                MenuItem::action("Settings...", settings::OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit ev-view", Quit),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Toggle Inspector", layout::ToggleInspector),
                MenuItem::action("Start or End Voice", voice::ToggleVoice),
            ],
        },
        Menu {
            name: "Go".into(),
            items: vec![
                MenuItem::action("Next Session Needing You", root::NextNeedingYou),
                MenuItem::action("Next Tab", root::NextTab),
                MenuItem::action("Previous Tab", root::PreviousTab),
            ],
        },
    ]
}

#[cfg(test)]
mod startup_tests {
    #[test]
    fn local_open_requires_a_full_lowercase_id() {
        assert!(super::full_session_id("0123456789abcdef0123456789abcdef"));
        for invalid in [
            "",
            "abc",
            "--local",
            "0123456789ABCDEF0123456789ABCDEF",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
        ] {
            assert!(!super::full_session_id(invalid), "{invalid:?}");
        }
    }
}
