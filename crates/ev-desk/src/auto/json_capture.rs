//! A JSON Lines file in Desk's preview, from the offscreen Metal presenter.
use super::offscreen::Window;
use crate::{app::Setup, staged};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[test]
#[ignore = "offscreen appearance capture; EV_JSON_CAPTURE names the output directory"]
fn json_lines_captures() {
    let directory =
        std::path::PathBuf::from(std::env::var_os("EV_JSON_CAPTURE").expect("capture directory"));
    std::fs::create_dir_all(&directory).expect("capture directory");
    let journal = include_str!("../../../ev-protocol/tests/fixtures/subagent.jsonl");
    for (name, width, dark) in [
        ("light", 1100, false),
        ("dark", 1100, true),
        ("narrow", 560, false),
    ] {
        let (source, key) = staged::single(
            staged::read(journal),
            "JSON Lines",
            ev_live::SessionStatus::Idle,
        );
        let mut setup = Setup::new(Arc::new(source));
        setup.open = vec![key.clone()];
        setup.clock = crate::showcase::clock();
        let mut window = Window::new(setup, width, 760, dark);
        window.draw();
        let pane = window.desk().panes().command();
        window
            .desk()
            .open_transcript_file(pane, &key, journal.to_owned());
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            window.draw();
            std::thread::sleep(Duration::from_millis(5));
        }
        window.save(&directory, name);
    }
}
