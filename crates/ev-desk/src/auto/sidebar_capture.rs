//! Offscreen pictures of the sidebar, light and dark, at its default and
//! least width, with a subsession's tab lighting its parent's row.
use super::offscreen::Window;
use crate::app::Setup;
use ev_host::{Event, Pointer, PointerKind};
use ev_live::SessionKey;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
#[ignore = "explicit offscreen Metal capture; EV_SIDEBAR_CAPTURE names the output directory"]
fn sidebar_captures() {
    let output = std::env::var_os("EV_SIDEBAR_CAPTURE").expect("capture directory");
    let output = Path::new(&output);
    std::fs::create_dir_all(output).unwrap();
    for (ink, dark) in [("light", false), ("dark", true)] {
        let source = crate::staged::assistants();
        let mut setup = Setup::new(Arc::new(source));
        // the roster's ages are from the showcase's now
        setup.clock = Arc::new(|| crate::showcase::NOW_MS);
        let mut window = Window::new(setup, 1180, 720, dark);
        if !window.desk().sidebar_open {
            window.desk().toggle_sidebar();
        }
        // some results are new and some have only their age
        let since = chrono::DateTime::from_timestamp_millis(crate::showcase::NOW_MS - 3_000_000)
            .expect("a date");
        window
            .desk()
            .set_seen_record(crate::record::Seen::new(since.fixed_offset()));
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            window.draw();
            std::thread::sleep(Duration::from_millis(10));
        }
        window.save(output, &format!("sidebar-{ink}"));
        let mut pose = |name: &str, set: &dyn Fn(&mut crate::app::Desk)| {
            set(window.desk());
            for _ in 0..40 {
                window.draw();
                std::thread::sleep(Duration::from_millis(10));
            }
            window.save(output, &format!("{name}-{ink}"));
        };
        pose("filter", &|desk| {
            desk.filters.menu = Some(crate::chrome::side::Menu::Filter);
        });
        pose("more", &|desk| {
            desk.filters.menu = Some(crate::chrome::side::Menu::More);
        });
        pose("search", &|desk| {
            desk.filters.menu = None;
            desk.filters.focus = true;
        });
        pose("open", &|desk| {
            desk.filters.searching = crate::chrome::side::Searching::Closed;
            desk.open_assistant(0);
        });
        pose("tab", &|desk| {
            desk.open_session(&SessionKey::new("alpha", "c0000001"));
        });
        window.desk().set_sidebar_width(200.0);
        // the hover card, on the row under the selected one
        window.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (90.0, 362.0),
        )));
        for _ in 0..40 {
            window.draw();
            std::thread::sleep(Duration::from_millis(10));
        }
        window.save(output, &format!("narrow-{ink}"));
    }
}
