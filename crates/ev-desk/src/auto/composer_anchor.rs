//! Matched native captures of a message before, during, and after a notice.

use super::offscreen::Window;
use crate::app::Setup;
use ev_draw::geom::Rect;
use ev_ui::Role;
use std::path::Path;
use std::time::{Duration, Instant};

const NOTICE: &str = "Could not open the file. Choose another file from the Files panel and retry.";

fn field(window: &Window) -> Rect {
    window
        .script
        .handler()
        .geometry()
        .iter()
        .find(|n| {
            n.role() == Role::TextField
                && (n.label().starts_with("Send a message")
                    || n.label().starts_with("Steer the running turn"))
        })
        .expect("visible message field")
        .rect()
}

fn shows(window: &Window, text: &str) -> bool {
    window
        .script
        .handler()
        .geometry()
        .iter()
        .any(|n| n.label() == text)
}

fn capture(width: u16, dark: bool, directory: &Path) {
    let (source, firehose, keys) = super::MESSAGES.build();
    firehose.pause_live();
    let mut setup = Setup::new(source);
    setup.open = keys;
    setup.firehose = Some(firehose);
    setup.clock = crate::showcase::clock();
    let mut window = Window::new(setup, width, 800, dark);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        window.draw();
        if window
            .desk()
            .feed()
            .is_some_and(|f| f.snapshot().events > 0)
        {
            break;
        }
        assert!(Instant::now() < deadline, "staged session ready");
        std::thread::sleep(Duration::from_millis(5));
    }
    window
        .desk()
        .feed()
        .unwrap()
        .composer
        .field
        .set_text("Keep this draft.");
    window.draw();
    let before = field(&window);
    let name = format!("composer-{width}-{}", if dark { "dark" } else { "light" });
    window.save(directory, &format!("{name}-before"));
    window.desk().notify(NOTICE.to_owned());
    window.draw();
    assert!(shows(&window, NOTICE));
    assert_eq!(field(&window), before);
    window.save(directory, &format!("{name}-during"));
    window
        .script
        .advance(crate::app::NOTICE_FOR + Duration::from_secs(1));
    window.draw();
    assert!(!shows(&window, NOTICE));
    assert_eq!(field(&window), before);
    window.save(directory, &format!("{name}-after"));

    window
        .desk()
        .feed()
        .unwrap()
        .composer
        .field
        .set_text("/fork Compare the approaches");
    window.draw();
    assert!(shows(&window, "Fork · Files stay shared"));
    window.save(directory, &format!("{name}-fork"));

    let home = format!("home-{width}-{}", if dark { "dark" } else { "light" });
    let draft = "Review the current project.";
    let failure = "The provider refused this session. Reconnect in Settings and retry.";
    window.desk().stage_home(&[], Vec::new(), draft);
    window.draw();
    let before = field(&window);
    window.save(directory, &format!("{home}-before"));
    window.desk().stage_home_prep(Some(failure));
    window.draw();
    assert!(shows(&window, failure));
    assert_eq!(field(&window), before);
    window.save(directory, &format!("{home}-during"));
    window.desk().stage_home(&[], Vec::new(), draft);
    window.draw();
    assert!(!shows(&window, failure));
    assert_eq!(field(&window), before);
    window.save(directory, &format!("{home}-after"));
}

#[test]
#[ignore = "explicit Metal capture; EV_COMPOSER_CAPTURE names the output directory"]
fn native_composer_notice_captures() {
    let output = std::env::var_os("EV_COMPOSER_CAPTURE").expect("capture directory");
    let directory = Path::new(&output);
    std::fs::create_dir_all(directory).expect("capture directory");
    for width in [640, 1200] {
        for dark in [false, true] {
            capture(width, dark, directory);
        }
    }
}
