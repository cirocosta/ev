//! The find bar floats over the feed (`chrome::search`): the composer
//! stays where it is and keeps working, the bar sits 8 inside the feed's
//! top and right edges in the popup look, Esc gives the keyboard back to
//! where it was when the search began, the match the search goes to
//! shows below the bar, and Cmd-F while it shows selects its query.

use crate::common;

use common::{Rig, journal, journal_titled};
use ev_desk::chrome::search::REVEAL_INSET;
use ev_draw::geom::Rect;
use ev_host::{Key, Modifiers, code};
use ev_live::RowBody;
use ev_ui::Role;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

/// The rectangle of the first node of `role` labelled `label`.
fn node(rig: &Rig, role: Role, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .find(|n| n.role() == role && n.label() == label)
        .map(|n| n.rect())
}

/// How many nodes of `role` are labelled `label`.
fn count(rig: &Rig, role: Role, label: &str) -> usize {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .filter(|n| n.role() == role && n.label() == label)
        .count()
}

/// The feed's rectangle in the window.
fn feed(rig: &Rig) -> Rect {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .find(|n| n.role() == Role::List && n.rect().x > 100.0)
        .map(|n| n.rect())
        .expect("the feed")
}

fn find_field(rig: &Rig) -> Option<Rect> {
    node(rig, Role::TextField, "Search this chat")
}

fn composer_field(rig: &Rig) -> Rect {
    node(rig, Role::TextField, "Send a message, or / for commands").expect("the composer's field")
}

fn search_for(rig: &mut Rig, text: &str) {
    rig.cmd('f', code::F);
    rig.type_text(text);
    rig.settle("the scan is done", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(query, _)| query == text))
    });
}

fn escape(rig: &mut Rig) {
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

fn searching(rig: &mut Rig) -> bool {
    rig.desk().feed().expect("feed").searching()
}

#[test]
fn the_bar_floats_8_inside_the_feed_in_the_popup_look() {
    // a long feed, its match at the end: the bar has no reason to step
    // aside from it
    let turns: Vec<(String, String)> = (0..60)
        .map(|n| (format!("prompt {n}"), format!("answer {n}")))
        .collect();
    let mut refs: Vec<(&str, &str)> = turns
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    refs[59].1 = "the needle";
    let mut rig = Rig::with_journal(&journal(&refs));
    search_for(&mut rig, "needle");
    let feed = feed(&rig);
    let field = find_field(&rig).expect("the find field");
    let close = node(&rig, Role::Button, "Close search").expect("Close");
    let previous = node(&rig, Role::Button, "Previous match").expect("Previous");
    let next = node(&rig, Role::Button, "Next match").expect("Next");
    // the panel's padding is 4: its edges are 4 outside the controls
    assert!(near(field.y - 4.0, feed.y + 8.0), "{field:?} in {feed:?}");
    assert!(
        near(close.x + close.w + 4.0, feed.x + feed.w - 8.0),
        "{close:?} in {feed:?}"
    );
    assert!(near(field.h, 28.0), "the field is a control tall");
    for (name, button) in [("Previous", previous), ("Next", next), ("Close", close)] {
        assert!(
            near(button.w, 28.0) && near(button.h, 28.0),
            "{name} {button:?}"
        );
    }
    // 8 between the parts
    assert!(near(next.x - (previous.x + previous.w), 8.0));
    assert!(near(close.x - (next.x + next.w), 8.0));
    // each button's 16-point icon is painted (in the float's layer, over
    // its panel), centered in it
    let glyph_in = |r: Rect| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(instance, _)| instance)
            .filter(|i| i.glyph_slot().is_some())
            .any(|i| {
                let at = i.rect();
                near(at.w, 16.0)
                    && near(at.x + at.w / 2.0, r.x + r.w / 2.0)
                    && near(at.y + at.h / 2.0, r.y + r.h / 2.0)
            })
    };
    for (name, button) in [("Previous", previous), ("Next", next), ("Close", close)] {
        assert!(glyph_in(button), "{name} has its icon");
    }
}

#[test]
fn the_composer_stays_in_place_and_takes_a_click_while_the_bar_shows() {
    let mut rig = Rig::with_journal(&journal(&[("one needle", "two needle")]));
    let before = composer_field(&rig);
    search_for(&mut rig, "needle");
    assert_eq!(composer_field(&rig), before, "the box did not move");
    rig.click(before.x + 20.0, before.y + before.h / 2.0);
    assert!(
        rig.desk().keyboard_in_composer(),
        "the click took the keyboard"
    );
    rig.type_text("a reply");
    let draft = rig
        .desk()
        .feed()
        .expect("feed")
        .composer
        .field
        .text()
        .to_owned();
    assert_eq!(draft, "a reply");
    assert!(searching(&mut rig), "the bar stays open");
    assert!(find_field(&rig).is_some());
}

#[test]
fn escape_gives_the_keyboard_back_to_the_composer_or_the_feed() {
    let mut rig = Rig::with_journal(&journal(&[("one needle", "two needle")]));
    rig.cmd('l', code::L);
    assert!(rig.desk().keyboard_in_composer());
    search_for(&mut rig, "needle");
    assert!(!rig.desk().keyboard_in_composer(), "the field has it");
    escape(&mut rig);
    assert!(!searching(&mut rig), "Esc closed the search");
    assert!(rig.desk().keyboard_in_composer(), "back in the composer");
    // from the feed: the feed has it again
    rig.desk().focus_feed();
    rig.nudge();
    assert!(rig.desk().keyboard_in_feed());
    search_for(&mut rig, "needle");
    assert!(!rig.desk().keyboard_in_feed());
    escape(&mut rig);
    assert!(!searching(&mut rig));
    assert!(rig.desk().keyboard_in_feed(), "back in the feed");
    assert!(!rig.desk().keyboard_in_composer());
}

#[test]
fn closing_the_bar_gives_the_keyboard_back_to_the_draft_editor() {
    let mut rig = Rig::with_journal(&journal(&[("one needle", "two needle")]));
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.settle("the draft editor has the keyboard", |desk| {
        desk.keyboard_in_draft()
    });
    // Cmd-F in the editor is the editor's own find: the palette's Search
    // and `/search` open the chat's
    rig.desk().start_search();
    rig.nudge();
    assert!(searching(&mut rig));
    assert!(!rig.desk().keyboard_in_draft());
    rig.click_label("Close search");
    assert!(!searching(&mut rig));
    assert!(rig.desk().keyboard_in_draft(), "back in the draft editor");
}

#[test]
fn escape_shows_the_file_again_with_the_keyboard_in_its_editor() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().open_file("notes.txt", 1);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok(("abc\nabc\n", "v1")));
    rig.settle("the file has the keyboard", |desk| {
        desk.documents_consumed() > before && desk.keyboard_in_file()
    });
    rig.desk().start_search();
    rig.nudge();
    assert!(rig.desk().conversation_shown(), "the chat is searched");
    assert!(searching(&mut rig));
    escape(&mut rig);
    rig.settle("the file is back with the keyboard", |desk| {
        !desk.conversation_shown() && desk.keyboard_in_file()
    });
    assert!(!searching(&mut rig));
}

#[test]
fn escape_shows_the_terminal_again_with_the_keyboard_in_its_grid() {
    let (mut setup, firehose) = ev_desk::showcase::setup(common::calm(), 1);
    let source = ev_live::SyntheticTerminals::new();
    setup.terminals = Some(source);
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
    let live = |desk: &mut ev_desk::app::Desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live() && tab.focused())
    };
    rig.settle("the shell has the keyboard", live);
    // the grid leaves Command to the window
    rig.cmd('f', code::F);
    assert!(rig.desk().conversation_shown());
    assert!(searching(&mut rig));
    escape(&mut rig);
    rig.settle("the terminal is back with the keyboard", live);
    assert!(!searching(&mut rig));
}

#[test]
fn the_match_the_search_goes_to_shows_below_the_bar() {
    let turns: Vec<(String, String)> = (0..60)
        .map(|n| {
            let prompt = if n == 30 {
                "the needle".to_owned()
            } else {
                format!("prompt {n}")
            };
            (prompt, format!("answer {n}"))
        })
        .collect();
    let refs: Vec<(&str, &str)> = turns
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let mut rig = Rig::with_journal(&journal(&refs));
    let id = rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Text(t) if t.text.contains("needle")))
        .map(|r| r.id.0)
        .expect("the needle's row");
    // the row sits at the feed's top edge, where the bar will float
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .reveal(id);
    rig.nudge();
    let top = |rig: &mut Rig| {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface()
            .row_top(id)
            .expect("the row")
    };
    let feed_top = feed(&rig).y;
    assert!(top(&mut rig) < feed_top + REVEAL_INSET, "under the bar");
    search_for(&mut rig, "needle");
    rig.pump();
    let field = find_field(&rig).expect("the bar");
    // the panel's bottom is 4 below the field
    let bar_bottom = field.y + field.h + 4.0;
    assert!(
        top(&mut rig) >= bar_bottom,
        "the match at {} is below the bar ending at {bar_bottom}",
        top(&mut rig)
    );
    // with the bar closed a reveal goes to the top edge again
    escape(&mut rig);
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Tail);
    rig.nudge();
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .reveal(id);
    rig.nudge();
    assert!(near(top(&mut rig), feed_top), "no inset once closed");
}

#[test]
fn cmd_f_while_the_bar_shows_keeps_one_bar_and_selects_the_query() {
    let mut rig = Rig::with_journal(&journal(&[("one needle", "two needle")]));
    search_for(&mut rig, "needle");
    rig.desk().focus_composer();
    rig.nudge();
    rig.cmd('f', code::F);
    assert_eq!(count(&rig, Role::TextField, "Search this chat"), 1);
    assert!(!rig.desk().keyboard_in_composer(), "the field took it back");
    let selection = rig
        .desk()
        .feed()
        .expect("feed")
        .search()
        .expect("search")
        .field
        .selection();
    assert_eq!(selection, (0, 6), "the query is selected");
    // typing replaces it
    rig.type_text("two");
    let text = rig
        .desk()
        .feed()
        .expect("feed")
        .search()
        .expect("search")
        .field
        .text()
        .to_owned();
    assert_eq!(text, "two");
}

#[test]
fn a_menu_opened_while_the_bar_shows_draws_above_it_and_takes_the_click() {
    let mut rig = Rig::with_journal(&journal(&[("one needle", "two needle")]));
    // Bring the right-anchored search bar under the adjacent view menu.
    rig.resize(650.0, Rig::window_size().1);
    search_for(&mut rig, "needle");
    rig.click_label("Open view");
    let files = node(&rig, Role::MenuItem, "Files").expect("the view menu");
    let field = find_field(&rig).expect("the bar");
    let bar = Rect::new(field.x - 4.0, field.y - 4.0, 400.0, field.h + 8.0);
    assert!(
        files.y < bar.y + bar.h && files.x + files.w > bar.x,
        "the menu's first row {files:?} overlaps the bar {bar:?}"
    );
    // the frame draws the layers in order: the menu's shadow (its surface)
    // comes after the bar's
    let shadows: Vec<f32> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| i.blur() > 0.0)
        .map(|(i, _)| i.rect().h)
        .collect();
    let bar_at = shadows
        .iter()
        .position(|h| near(*h, bar.h))
        .expect("the bar's");
    let menu_at = shadows
        .iter()
        .position(|h| *h > bar.h + 1.0)
        .expect("the menu's");
    assert!(menu_at > bar_at, "the menu over the bar: {shadows:?}");
    // a click where the two overlap is the menu's
    let x = files.x.max(bar.x) + 4.0;
    let y = files.y + 4.0;
    rig.click(x, y);
    assert!(
        rig.desk().views().shown.is_some(),
        "the click opened Files, not the bar"
    );
}

#[test]
fn a_match_in_the_first_rows_moves_the_bar_below_its_row() {
    let turns: Vec<(String, String)> = (0..40)
        .map(|n| {
            let prompt = match n {
                0 => "the needle".to_owned(),
                30 => "another needle".to_owned(),
                _ => format!("prompt {n}"),
            };
            (prompt, format!("answer {n}"))
        })
        .collect();
    let refs: Vec<(&str, &str)> = turns
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let mut rig = Rig::with_journal(&journal(&refs));
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_to_top();
    rig.nudge();
    search_for(&mut rig, "needle");
    rig.pump();
    let row = {
        let feed = rig.desk().feed().expect("feed");
        let search = feed.search().expect("search");
        let id = search
            .current()
            .and_then(|at| search.set().get(at))
            .map(|m| m.row)
            .expect("the current match");
        feed.view().surface().row_rect(id).expect("its row")
    };
    let feed_top = feed(&rig).y;
    assert!(
        row.y < feed_top + REVEAL_INSET,
        "the match's row at {} cannot scroll below the bar",
        row.y
    );
    let field = find_field(&rig).expect("the bar");
    // the panel's top is 4 above the field
    assert!(
        field.y - 4.0 >= row.y + row.h,
        "the bar at {} hangs under the row ending at {}",
        field.y - 4.0,
        row.y + row.h
    );
    // a match further down puts the bar back
    rig.enter(false);
    rig.pump();
    let field = find_field(&rig).expect("the bar");
    assert!(
        near(field.y - 4.0, feed_top + 8.0),
        "back at the top: {field:?}"
    );
}
