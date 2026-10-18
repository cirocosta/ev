//! ev-view: a native viewer for ev sessions.

mod cards;
mod cli;
mod dump;
mod feed;
mod inspector;
mod markdown;
mod root;
mod session;
mod summary;
mod theme;
mod timeline;
mod tools;

use gpui::{
    App, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size,
};

const USAGE: &str = "usage: ev-view [open SESSION | sessions | dump FILE | dump --live SESSION]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => open_window(None),
        ["open", session] => open_window(Some((*session).to_string())),
        ["sessions"] => exit_on_error(cli::sessions()),
        ["dump", "--live", session] => exit_on_error(cli::dump(session, true)),
        ["dump", path] => exit_on_error(cli::dump(path, false)),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}

fn exit_on_error(result: Result<(), String>) {
    if let Err(err) = result {
        eprintln!("ev-view: {err}");
        std::process::exit(1);
    }
}

fn open_window(open: Option<String>) {
    Application::new().run(|cx: &mut App| {
        let fonts = theme::FONTS
            .iter()
            .map(|font| std::borrow::Cow::Borrowed(*font))
            .collect();
        if let Err(err) = cx.text_system().add_fonts(fonts) {
            eprintln!("ev-view: fonts: {err}");
        }
        let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("ev-view".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|cx| root::Root::new(open, cx)),
        )
        .expect("open the window");
        cx.activate(true);
    });
}
