//! Synthetic diagram appearance evidence using Metal/CoreText without a host window.

use super::offscreen::Window;
use crate::app::Setup;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
#[ignore = "explicit offscreen appearance capture; EV_INLINE_MERMAID_CAPTURE names output directory"]
fn native_inline_mermaid_captures() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_INLINE_MERMAID_CAPTURE").expect("capture directory"),
    );
    std::fs::create_dir_all(&directory).expect("capture directory");
    for width in [420, 900] {
        for dark in [false, true] {
            capture(width, dark, &directory);
        }
    }
}

fn capture(width: u16, dark: bool, directory: &std::path::Path) {
    let (source, key) = crate::staged::diagrams();
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![key];
    setup.clock = crate::showcase::clock();
    let mut window = Window::new(setup, width, 900, dark);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        window.draw();
        let desk = window.desk();
        let ready = desk.feed().is_some_and(|feed| {
            feed.view().surface().shown_rows().any(|row| {
                row.chunk
                    .is_some_and(|chunk| chunk.hit_rect(crate::feed::hit::EXPAND_CONTROL).is_some())
            })
        });
        if ready && desk.pictures_pending() == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "ready synthetic diagram: ready={ready}, pending={}, rows={:?}",
            desk.pictures_pending(),
            desk.feed().map(|feed| feed
                .view()
                .surface()
                .shown_rows()
                .map(|row| (
                    row.id,
                    row.rect,
                    row.chunk.map(|chunk| chunk.images().len())
                ))
                .collect::<Vec<_>>())
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // allow ready tile notifications and the theme's raster pass to settle.
    for _ in 0..16 {
        window.draw();
    }
    let name = format!(
        "inline-mermaid-{width}-{}",
        if dark { "dark" } else { "light" }
    );
    window.save(directory, &name);
    // the header's words show only while the pointer is on the drawing
    let body = window.desk().feed().and_then(|feed| {
        feed.view().surface().shown_rows().find_map(|row| {
            let body = row.chunk?.hit_rect(crate::feed::hit::EXPAND)?;
            Some((row.rect.x + body.x + 40.0, row.rect.y + body.y + 20.0))
        })
    });
    if let Some(point) = body {
        window.send(ev_host::Event::Pointer(ev_host::Pointer::new(
            ev_host::PointerKind::Moved,
            point,
        )));
        window.draw();
        window.draw();
        window.save(directory, &format!("{name}-hover"));
    }
}
