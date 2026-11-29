//! Typing into Home key by key, through the window's input path, and
//! printing what the reader sees after each key: the box, the strip, the
//! picker's rows, what is red, whether Start can send. A walkthrough to
//! read, not a gate: `cargo test -p ev-desk --test desk home_walkthrough
//! -- --ignored --nocapture`.

use crate::common::{self, Rig, calm};

fn report(rig: &mut Rig, typed: &str) {
    rig.pump();
    let message = rig
        .desk()
        .start_message()
        .map(str::to_owned)
        .unwrap_or_default();
    let strip = rig.desk().home_strip().unwrap_or_else(|| "-".into());
    let picker = rig
        .desk()
        .start_picker()
        .map_or_else(|| "-".to_owned(), |(rows, at)| format!("{rows:?} at {at}"));
    let (broken, red) = rig.desk().home_broken();
    let start = rig.rect_of("Start").is_some();
    let hint_red = rig.rect_of("Fix the red reference, or esc on it").is_some();
    println!(
        "{typed:<28} | box {message:<40} | strip {strip:<60} | picker {picker} | broken {broken} red {red} hint-red {hint_red} start {start}"
    );
}

fn walk(steps: &[&str]) {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let _ = common::journal(&[]);
    for step in steps {
        match *step {
            "<tab>" => rig.key(
                ev_host::Key::Tab,
                ev_host::Modifiers::NONE,
                ev_host::code::TAB,
            ),
            "<down>" => rig.key(
                ev_host::Key::Down,
                ev_host::Modifiers::NONE,
                ev_host::code::ARROW_DOWN,
            ),
            "<enter>" => rig.enter(false),
            "<esc>" => rig.key(
                ev_host::Key::Escape,
                ev_host::Modifiers::NONE,
                ev_host::code::ESCAPE,
            ),
            typed => rig.type_text(typed),
        }
        report(&mut rig, step);
    }
}

#[test]
#[ignore = "a walkthrough to read; run with --ignored --nocapture"]
fn home_walkthrough() {
    println!("-- a git repository, letter by letter");
    walk(&[
        "let's work on ",
        "@",
        "g",
        "i",
        "t",
        ":",
        "cirocosta/",
        "ev",
        " ",
    ]);
    println!("-- a kind by its first letters, then tab");
    walk(&["work on ", "@", "g", "<tab>", "cirocosta/ev", " "]);
    println!("-- a pull request by its word");
    walk(&["review ", "@pr", "<tab>", "cirocosta/ev#9", "<enter>"]);
    println!("-- a letter that matches no place");
    walk(&["fix ", "@c", "<enter>"]);
    println!("-- the github shorthand");
    walk(&["fix ", "@", "c", "irocosta/ev#12", "3", " "]);
}
