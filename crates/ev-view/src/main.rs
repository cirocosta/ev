//! ev-view: a native viewer for ev sessions.

// modules other viewer crates own, reached as if local (`crate::theme`).
use ev_view_document::{diagram, file_preview, images, markdown, svg};
use ev_view_editor::file_editor;
use ev_view_ui::{border, editor, icons, perf, selection, theme};

mod activity;
mod annotation;
mod archive_review;
mod archives;
mod attention;
#[cfg(feature = "perf")]
mod bench;
mod cards;
mod changes;
mod cli;
mod collections;
mod commands;
mod comments;
mod composer;
mod connect_machine;
mod crumbs;
#[cfg(target_os = "macos")]
mod dictate;
mod diff;
mod directory_session;
mod draft_editor;
mod dump;
mod feed;
mod flame;
mod fork_intents;
mod forms;
mod inspector;
mod instance;
mod jev;
mod layout;
mod machine;
mod memory;
mod new_session;
mod notify;
mod page;
mod panic_exit;
mod panic_log;
mod placement;
mod processes;
mod projects;
mod question;
mod record;
mod refs;
mod review;
mod root;
mod session;
mod settings;
mod shell;
mod shortcuts;
mod showcase;
mod skills;
mod sound;
mod subagent;
mod summary;
mod terminal;
mod timeline;
mod tools;
mod voice;
mod work_project_manager;
mod workbench_store;

use ev_gui::{
    App, Application, Bounds, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions,
    actions, point, prelude::*, px, size,
};

// transcripts, markdown and layout allocate many small values; perf builds
// count allocations with a wrapper around the same allocator.
#[cfg(not(feature = "perf"))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// A session by machine name and id.
type SessionKey = (String, String);

actions!(ev_view, [Quit]);

const USAGE: &str = "usage: ev-view [open [--local] SESSION | settings | sessions | dump [--full] FILE | dump [--full] --live SESSION | sound-test | dictation-preview | showcase]";

fn main() {
    perf::started();
    // before any work, so that every later panic leaves a record.
    if let Some(log) = record::path("logs/view.log") {
        panic_log::install(log.clone());
        // nobody is at the bench to dismiss an alert: there a panic under
        // a window callback aborts, as it did.
        if std::env::args_os()
            .nth(1)
            .is_none_or(|command| command != "perf")
        {
            panic_exit::install(log);
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => open_window(instance::Request::Activate),
        ["open", session] if !session.starts_with('-') => {
            open_window(instance::Request::Cluster((*session).to_string()));
        }
        ["open", "--local", session] if full_session_id(session) => {
            open_window(instance::Request::Local((*session).to_string()));
        }
        ["settings"] => open_window(instance::Request::Settings),
        ["sessions"] => exit_on_error(cli::sessions()),
        ["sound-test"] => exit_on_error(sound::demo()),
        ["dictation-preview"] => preview_dictation(),
        ["showcase"] => showcase::open(),
        ["dump", rest @ ..] => dump_command(rest),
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

/// The overlay fixture: Native panel states with no microphone or hotkey.
#[cfg(target_os = "macos")]
fn preview_dictation() {
    Application::new()
        .with_assets(icons::Assets)
        .run(|cx: &mut App| {
            setup(cx);
            dictate::preview();
        });
}

#[cfg(not(target_os = "macos"))]
fn preview_dictation() {
    eprintln!("ev-view: the overlay preview runs on macOS only");
}

fn dump_command(args: &[&str]) {
    match cli::parse_dump(args) {
        Ok(Some(args)) => exit_on_error(cli::dump(args.target, args.live, args.full)),
        Ok(None) => println!("{}", cli::DUMP_USAGE),
        Err(error) => {
            eprintln!("ev-view: {error}\n{}", cli::DUMP_USAGE);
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
    // ev has tabs of its own. AppKit's window tabbing would set up a tab
    // group for every window that opens, which a window's first frame
    // waits for.
    #[cfg(target_os = "macos")]
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
    }
    setup_fonts(cx);
    cx.set_global(layout::Panes::load());
}

fn setup_fonts(cx: &mut App) {
    let fonts = theme::FONTS
        .iter()
        .map(|font| std::borrow::Cow::Borrowed(*font))
        .collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("ev-view: fonts: {err}");
    }
    perf::startup("fonts");
    markdown::use_text_system(cx.text_system().clone());
}

fn full_session_id(id: &str) -> bool {
    ev_protocol::is_lower_hex(id, 32)
}

fn open_window(request: instance::Request) {
    let owner = match instance::Scope::local()
        .and_then(|scope| instance::launch(&scope, request.clone()))
    {
        Ok(instance::Launch::Forwarded) => return,
        Ok(instance::Launch::Owner(owner)) => owner,
        Err(error) => {
            exit_on_error(Err(error.to_string()));
            return;
        }
    };
    let requests = owner.requests.clone();
    let application = Application::new().with_assets(icons::Assets);
    application.on_reopen(|cx| handle_launch(instance::Request::Activate, cx));
    application.run(move |cx: &mut App| {
        setup(cx);
        cx.on_action(|_: &Quit, cx| settings::quit(cx));
        cx.on_action(|_: &settings::OpenSettings, cx| settings::open(cx));
        layout::init(cx);
        shortcuts::init(cx);
        sound::init(cx);
        #[cfg(target_os = "macos")]
        dictate::install();
        handle_launch(request, cx);
        cx.set_menus(menus());
        cx.spawn(async move |cx| {
            while let Ok(request) = requests.recv().await {
                if cx.update(|cx| handle_launch(request, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    });
    // stop the listener and remove its endpoint before releasing the lease.
    drop(owner);
}

fn handle_launch(request: instance::Request, cx: &mut App) {
    if request == instance::Request::Settings {
        settings::open(cx);
        cx.activate(true);
        return;
    }
    let target = match request {
        instance::Request::Cluster(id) => Some(root::OpenTarget::Cluster(id)),
        instance::Request::Local(id) => Some(root::OpenTarget::Local(id)),
        _ => None,
    };
    if let Some(window) = cx
        .windows()
        .iter()
        .find_map(ev_gui::AnyWindowHandle::downcast::<root::Root>)
    {
        let _ = window.update(cx, |root, window, cx| {
            if let Some(target) = target {
                root.request_open(target, cx);
            }
            window.activate_window();
        });
    } else {
        open_main_window(target, cx);
    }
    cx.activate(true);
}

fn open_main_window(open: Option<root::OpenTarget>, cx: &mut App) {
    let feed = feed::machines();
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
            let root = cx.new(|cx| root::Root::new(open, feed, cx));
            let follower = root.downgrade();
            window
                .observe_window_appearance(move |window, cx| {
                    theme::set_appearance(window.appearance());
                    window.refresh();
                    // the terminals' colors are the server's: tell it.
                    if let Some(root) = follower.upgrade() {
                        root.update(cx, root::Root::follow_appearance);
                    }
                })
                .detach();
            root.update(cx, |root, cx| root.watch_window(window, cx));
            window.focus(&root.read(cx).focus);
            root
        },
    )
    .expect("open the window");
    perf::startup("window");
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
            name: "File".into(),
            items: vec![
                MenuItem::action("New Session", root::NewSession),
                MenuItem::action("New Directory Session", root::NewDirectorySession),
                MenuItem::separator(),
                MenuItem::action("Close Tab", root::CloseTab),
                MenuItem::action("Reopen Closed Tab", root::ReopenClosedTab),
                MenuItem::action("Recovery Drafts", root::RecoveryDrafts),
            ],
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::action("Cut", editor::Cut),
                MenuItem::action("Copy", editor::Copy),
                MenuItem::action("Paste", editor::Paste),
                MenuItem::separator(),
                MenuItem::action("Select All", editor::SelectAll),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Toggle Sidebar", layout::ToggleSidebar),
                MenuItem::action("Toggle Inspector", layout::ToggleInspector),
                MenuItem::action("Toggle Files", session::OpenExplorer),
                MenuItem::action("Start or End Voice", voice::ToggleVoice),
            ],
        },
        Menu {
            name: "Go".into(),
            items: vec![
                MenuItem::action("Open Palette", root::TogglePalette),
                MenuItem::action("Open File", root::OpenFilePicker),
                MenuItem::action("Home", root::Home),
                MenuItem::action("Back", root::Back),
                MenuItem::action("Forward", root::Forward),
                MenuItem::action("Focus Message Box", root::FocusComposer),
                MenuItem::separator(),
                MenuItem::action("Next Session Needing You", root::NextNeedingYou),
                MenuItem::action("Next Tab", root::NextTab),
                MenuItem::action("Previous Tab", root::PreviousTab),
                MenuItem::action("Move Session Beside", root::MoveBeside),
                MenuItem::action("Move Tab Left", root::MoveTabLeft),
                MenuItem::action("Move Tab Right", root::MoveTabRight),
                MenuItem::action("Move Tab to Next Column", root::MoveTabToNextColumn),
                MenuItem::action("Move Tab to Previous Column", root::MoveTabToPreviousColumn),
                MenuItem::action("Merge Pane (Keep Tabs)", root::CloseColumn),
                MenuItem::action("Merge Pane", root::CollapseAuxiliary),
                MenuItem::action("Swap Panes", root::SwapCompanion),
                MenuItem::action("Move Tab Beside", root::PromoteSurface),
                MenuItem::action("Widen Pane", root::WidenPane),
                MenuItem::action("Narrow Pane", root::NarrowPane),
                MenuItem::action("Focus Next Pane", root::FocusNextPane),
                MenuItem::action("Focus Previous Pane", root::FocusPreviousPane),
                MenuItem::separator(),
                MenuItem::action("Tab 1", root::SelectTab1),
                MenuItem::action("Tab 2", root::SelectTab2),
                MenuItem::action("Tab 3", root::SelectTab3),
                MenuItem::action("Tab 4", root::SelectTab4),
                MenuItem::action("Tab 5", root::SelectTab5),
                MenuItem::action("Tab 6", root::SelectTab6),
                MenuItem::action("Tab 7", root::SelectTab7),
                MenuItem::action("Tab 8", root::SelectTab8),
                MenuItem::action("Last Tab", root::SelectLastTab),
            ],
        },
        Menu {
            name: "Window".into(),
            items: vec![MenuItem::action("Minimize", root::Minimize)],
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
