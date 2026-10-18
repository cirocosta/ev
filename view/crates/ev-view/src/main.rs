//! ev-view: a native viewer for ev sessions.

mod cli;
mod dump;

use gpui::{
    App, Application, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    rgb, size,
};

const USAGE: &str = "usage: ev-view [sessions | dump FILE | dump --live SESSION]";

struct Hello;

impl Render for Hello {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0x0012_1418))
            .text_color(rgb(0x00e3_e6ec))
            .child("ev-view")
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => open_window(),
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

fn open_window() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(900.), px(600.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Hello),
        )
        .unwrap();
        cx.activate(true);
    });
}
