//! ev-view: a native viewer for ev sessions.

mod activity;
mod annotation;
mod archive_review;
mod archives;
mod attention;
#[cfg(feature = "perf")]
mod bench;
use ev_view_ui::border;
mod cards;
mod changes;
mod cli;
mod commands;
mod comments;
mod composer;
mod connect_machine;
mod crumbs;
use ev_view_document::diagram;
mod dictation;
mod diff;
mod directory_session;
use ev_view_editor::draft_editor;
mod dump;
use ev_view_ui::editor;
mod feed;
mod forms;
use ev_view_document::file_preview;
use ev_view_editor::file_editor;
mod flame;
mod goal;
use ev_view_document::images;
use ev_view_ui::icons;
mod inspector;
mod instance;
mod jev;
mod layout;
mod machine;
use ev_view_document::markdown;
mod memory;
mod new_session;
mod notify;
use ev_view_ui::perf;
mod page;
mod placement;
mod processes;
mod projects;
mod question;
mod record;
mod refs;
mod review;
mod root;
use ev_view_ui::selection;
mod session;
mod settings;
mod shortcuts;
mod skills;
mod sound;
mod subagent;
mod summary;
use ev_view_document::svg;
mod terminal;
mod terminal_demo;
use ev_view_ui::theme;
mod fork_intents;
mod timeline;
mod tools;
mod voice;
mod work_project_manager;
mod workbench_store;

use gpui::{
    App, Application, Bounds, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions,
    actions, point, prelude::*, px, size,
};

// transcripts, markdown and layout allocate many small values; perf builds
// count allocations with a wrapper around the same allocator.
#[cfg(not(feature = "perf"))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

actions!(ev_view, [Quit]);

const USAGE: &str = "usage: ev-view [open [--local] SESSION | settings | sessions | dump [--full] FILE | dump [--full] --live SESSION | sound-test | memory-demo | terminal-demo [--feed] | timeline-demo | activity-demo | program-demo]";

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
        ["sound-test"] => exit_on_error(sound::demo()),
        ["memory-demo"] => memory::demo::open(),
        ["terminal-demo"] | ["terminal-demo", "--feed"] => terminal_demo::open(false),
        ["timeline-demo"] => terminal_demo::open(true),
        ["activity-demo"] => terminal_demo::open_activity(),
        ["program-demo"] => terminal_demo::open_programs(),
        ["dump", rest @ ..] => dump_command(rest),
        #[cfg(feature = "perf")]
        [mode @ ("composer-preview" | "question-preview")] => {
            let questions = *mode == "question-preview";
            Application::new()
                .with_assets(icons::Assets)
                .run(move |cx: &mut App| {
                    setup(cx);
                    if questions {
                        session::preview::open_questions(cx);
                    } else {
                        session::preview::open_composers(cx);
                    }
                });
        }
        #[cfg(feature = "perf")]
        [mode @ ("visibility-preview" | "machine-preview")] => {
            let machine = *mode == "machine-preview";
            Application::new()
                .with_assets(icons::Assets)
                .run(move |cx: &mut App| {
                    setup(cx);
                    session::exploring::preview::open(cx, machine);
                });
        }
        #[cfg(feature = "perf")]
        ["scroll-preview", size @ ("short" | "long")] => {
            let short = *size == "short";
            Application::new()
                .with_assets(icons::Assets)
                .run(move |cx: &mut App| {
                    setup(cx);
                    root::perf::scroll_preview(cx, short);
                });
        }
        #[cfg(feature = "perf")]
        ["feed-style-preview", scene] => {
            let scene = (*scene).to_owned();
            Application::new()
                .with_assets(icons::Assets)
                .run(move |cx: &mut App| {
                    setup(cx);
                    session::style_preview::open(cx, &scene);
                });
        }
        #[cfg(feature = "perf")]
        ["feed-preview"] => {
            Application::new()
                .with_assets(icons::Assets)
                .run(|cx: &mut App| {
                    setup(cx);
                    session::preview::open(cx);
                });
        }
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
    let request = if settings_only {
        instance::Request::Settings
    } else {
        match open {
            Some(root::OpenTarget::Cluster(id)) => instance::Request::Cluster(id),
            Some(root::OpenTarget::Local(id)) => instance::Request::Local(id),
            None => instance::Request::Activate,
        }
    };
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
        .find_map(gpui::AnyWindowHandle::downcast::<root::Root>)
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
            window
                .observe_window_appearance(|window, _| {
                    theme::set_appearance(window.appearance());
                    window.refresh();
                })
                .detach();
            let root = cx.new(|cx| root::Root::new(open, feed, cx));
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
