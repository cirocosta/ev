//! A gallery for looking at diagrams without the window: renders every
//! `.mmd` file in `$EV_MERMAID_GALLERY` to an SVG beside it, in the dark
//! palette, with text measured at a fixed advance close to IBM Plex Sans.
//!
//! `cargo test -p ev-mermaid --test mermaid gallery:: -- --ignored`

use ev_mermaid::{FixedWidth, svg};

#[test]
#[ignore = "writes files; run by hand"]
fn gallery() {
    let Some(dir) = std::env::var_os("EV_MERMAID_GALLERY") else {
        return;
    };
    for entry in std::fs::read_dir(&dir).expect("reads the gallery") {
        let path = entry.expect("an entry").path();
        if path.extension().is_none_or(|e| e != "mmd") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("reads a diagram");
        let scene = ev_mermaid::render(&source, &FixedWidth(0.56))
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        std::fs::write(path.with_extension("svg"), svg(&scene)).expect("writes");
    }
}
