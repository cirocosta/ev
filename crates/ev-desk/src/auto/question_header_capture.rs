//! Synthetic question-header captures from Metal/CoreText, without a window.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::offscreen::Window;
use crate::{app::Setup, staged};

#[test]
#[ignore = "explicit offscreen appearance capture; EV_QUESTION_HEADER_CAPTURE names output directory"]
fn question_header_captures() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_QUESTION_HEADER_CAPTURE").expect("capture directory"),
    );
    std::fs::create_dir_all(&directory).expect("capture directory");
    let journal = include_str!("../../../ev-protocol/tests/fixtures/question.jsonl")
        .lines()
        .take(6)
        .collect::<Vec<_>>()
        .join("\n");
    for (name, width, height, sidebar) in [
        ("wide", 1200, 900, 272.0),
        ("narrow", 640, 900, 272.0),
        ("minimum", 640, 420, 480.0),
    ] {
        let (source, key) = staged::single(
            staged::read(&journal),
            "Question header",
            ev_live::SessionStatus::Question,
        );
        let mut setup = Setup::new(Arc::new(source));
        setup.open = vec![key];
        setup.clock = crate::showcase::clock();
        let mut window = Window::new(setup, width, height, false);
        window.desk().set_sidebar_open(true);
        window.desk().set_sidebar_width(sidebar);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            window.draw();
            if window
                .script
                .handler()
                .geometry()
                .iter()
                .any(|node| node.label() == "Decline to answer")
            {
                break;
            }
            assert!(Instant::now() < deadline, "question header did not render");
            std::thread::sleep(Duration::from_millis(5));
        }
        window.draw();
        window.save(&directory, name);
    }
}
