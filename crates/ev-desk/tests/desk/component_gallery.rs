//! The gallery uses production widgets without submitting fixture actions.

use crate::common::{self, Bus, Rig, calm};
use common::listed::{Listed, summary};
use common::rest::assert_rests;
use ev_desk::app::Setup;
use ev_desk::chrome::gallery::Section;
use ev_draw::geom::Rect;
use ev_host::code;
use ev_live::{Firehose, SessionKey};
use ev_ui::{Id, Role};
use std::sync::Arc;

fn gallery() -> (Rig, Bus) {
    gallery_at(Section::Composers)
}

fn gallery_at(section: Section) -> (Rig, Bus) {
    let source = Listed::new(
        vec![summary("fixture", None, 0)],
        &common::journal(&[("hi", "hello")]),
    );
    let bus = source.bus();
    let mut setup = Setup::new(Arc::new(source));
    setup.gallery = Some(section);
    // a real selected session must remain covered by the gallery.
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(Firehose::new(calm()));
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.resize(1400.0, 900.0);
    (rig, bus)
}

#[test]
fn holding_at_the_diff_edge_scrolls_past_the_commit_intro() {
    use ev_desk::theme::{Type, space};
    use ev_host::{Button, Event, Pointer, PointerKind};

    let (mut rig, _) = gallery();
    rig.resize(1000.0, 575.0);
    rig.click_label("Changes");
    rig.click_label("Open sample commit");
    let intro = "Keep a commit's file and reading position while switching tabs.";
    let y_before = rig.rect_of(intro).expect("commit intro").1;
    let geometry = rig.script.handler().geometry();
    let patch = geometry
        .iter()
        .filter(|node| node.role() == Role::List)
        .map(|node| node.clip())
        .find(|clip| clip.y > y_before && clip.h > 80.0)
        .expect("part of the diff is below the introduction");
    let line = Type::MONO.line + space::S4;
    // the first line of code: below the file's title and the skipped lines
    let x = patch.x + 126.0;
    let pointer = |kind, y| Event::Pointer(Pointer::new(kind, (x, y)).with_button(Button::Left));

    rig.send(pointer(PointerKind::Down, patch.y + 64.0 + 0.5 * line));
    rig.pump();
    let edge = patch.y + patch.h + 24.0;
    rig.send(pointer(PointerKind::Moved, edge));
    rig.pump();

    let y_after = rig.rect_of(intro).expect("commit intro").1;
    assert!(
        y_after < y_before,
        "holding at the lower edge must move the reader while the intro still leads"
    );
    rig.send(pointer(PointerKind::Up, edge));
    rig.pump();
    let released = rig.rect_of(intro).expect("commit intro after release");
    rig.nudge();
    assert_eq!(
        rig.rect_of(intro),
        Some(released),
        "the edge stops scrolling after release"
    );
    rig.cmd('c', code::C);
    assert!(
        rig.script.host().clipboard.as_deref().is_some_and(|text| {
            text.lines()
                .any(|line| line == "    let files = repository.changed_files();")
        }),
        "the selection reaches rows beyond its initial viewport"
    );
}

fn card(rig: &Rig, title: &str) -> usize {
    let geometry = rig.script.handler().geometry();
    let heading = geometry
        .iter()
        .find(|node| node.label() == title)
        .expect("specimen heading");
    geometry
        .node(heading.parent().unwrap())
        .unwrap()
        .parent()
        .unwrap()
}

fn field(rig: &Rig, title: &str) -> (Id, Rect) {
    let card = card(rig, title);
    let geometry = rig.script.handler().geometry();
    let field = geometry
        .iter()
        .find(|node| {
            if node.role() != Role::TextField {
                return false;
            }
            let mut parent = node.parent();
            while let Some(at) = parent {
                if at == card {
                    return true;
                }
                parent = geometry.node(at).and_then(|node| node.parent());
            }
            false
        })
        .expect("specimen field");
    (field.id(), field.rect())
}

fn copy_draft(rig: &mut Rig, title: &str) -> String {
    let (_, rect) = field(rig, title);
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    rig.script.host().clipboard.clone().expect("draft copied")
}

fn assert_cards_fit(rig: &Rig) {
    for title in [
        "Idle",
        "Draft",
        "Running · steer or queue",
        "Slash commands",
        "Plan",
        "Goal · working",
        "Goal · paused",
        "Pending inputs",
        "Question · saved draft",
        "Send failure",
        "Control handover",
        "Stopping / closed",
    ] {
        let geometry = rig.script.handler().geometry();
        let bounds = geometry.node(card(rig, title)).unwrap().rect();
        assert!(
            bounds.x >= 0.0
                && bounds.x + bounds.w <= 1400.0
                && bounds.y >= 0.0
                && bounds.y + bounds.h <= 900.0,
            "{title} card outside the viewport: {bounds:?}"
        );
    }
}

fn assert_in_specimen(rig: &Rig, title: &str, label: &str) {
    let geometry = rig.script.handler().geometry();
    let card = card(rig, title);
    let mut node = geometry
        .iter()
        .find(|node| node.label() == label)
        .expect("specimen output");
    loop {
        if node.index() == card {
            break;
        }
        node = geometry
            .node(node.parent().expect("output belongs to the specimen"))
            .unwrap();
    }
}

#[test]
fn composers_cover_sessions_and_keep_interactions_local() {
    let (mut rig, bus) = gallery();
    assert!(!rig.desk().conversation_shown());
    assert_cards_fit(&rig);
    let geometry = rig.script.handler().geometry();
    let field = geometry
        .iter()
        .find(|node| {
            node.role() == Role::TextField && node.label() == "Send a message, or / for commands"
        })
        .expect("idle field")
        .rect();
    rig.click(field.x + field.w / 2.0, field.y + field.h / 2.0);
    rig.type_text("A local message");
    rig.enter(false);
    assert!(
        rig.rect_of("Message accepted locally; no request sent.")
            .is_some()
    );
    assert!(
        bus.sent().is_empty(),
        "gallery submitted to the selected session"
    );
    rig.click_label("Message mode");
    assert!(rig.rect_of("Question waiting · Resume answering").is_some());
    rig.click_label("Question waiting · Resume answering");
    rig.click_label("Confirm state");
    assert!(
        rig.rect_of(
            "A terminal controls this session. Press Enter again to take control and send."
        )
        .is_some()
    );
    rig.click_label("Show closed");
    assert!(rig.rect_of("This session is closed").is_some());
    rig.click_label("Light");
    assert!(!rig.desk().dark());
    assert!(
        rig.rect_of("Dark").is_some(),
        "the appearance button must offer the other theme"
    );
    rig.click_label("Reset");
    assert!(
        rig.rect_of("Message accepted locally; no request sent.")
            .is_none()
    );
    assert!(rig.rect_of("Stopping…").is_some());
    assert_rests(&mut rig, "the untouched composer gallery");
    assert_eq!(bus.sent(), []);
}

#[test]
fn sections_and_narrow_layout_remain_reachable() {
    let (mut rig, bus) = gallery();
    for width in [640.0, 400.0] {
        rig.resize(width, 900.0);
        for label in ["Composers", "Controls", "Changes", "Light", "Reset"] {
            let (x, _, w, _) = rig.rect_of(label).expect("gallery navigation control");
            assert!(
                x >= 0.0 && x + w <= width,
                "{label} overflows {width}: x={x} w={w}"
            );
        }
        assert!(rig.rect_of("Idle").is_some());
        rig.click_label("Controls");
        assert!(rig.rect_of("Primary").is_some());
        for node in rig.script.handler().geometry().iter() {
            if node.role() == Role::TextField {
                let rect = node.rect();
                assert!(
                    rect.x >= 0.0 && rect.x + rect.w <= width,
                    "control field overflows {width}: {rect:?}"
                );
            }
        }
        rig.click_label("Changes");
        assert!(rig.rect_of("History").is_some());
        rig.click_label("Composers");
        assert!(rig.rect_of("Idle").is_some());
    }
    assert_rests(&mut rig, "switching gallery sections in a narrow window");
    assert_eq!(bus.sent(), []);
}

#[test]
fn control_fields_retain_text_and_follow_pointer_and_tab_focus() {
    use ev_host::{Key, Modifiers};
    let (mut rig, bus) = gallery();
    rig.click_label("Controls");
    let fields: Vec<_> = rig
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|node| node.role() == Role::TextField)
        .map(|node| node.id())
        .collect();
    assert!(fields.len() >= 2);
    let click = |rig: &mut Rig, id| {
        let rect = rig.script.handler().geometry().get(id).unwrap().rect();
        rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    };
    let copy = |rig: &mut Rig| {
        rig.cmd('a', code::A);
        rig.cmd('c', code::C);
        rig.script.host().clipboard.clone()
    };
    click(&mut rig, fields[0]);
    rig.type_text("left");
    rig.nudge();
    rig.type_text(" stays");
    assert_eq!(copy(&mut rig).as_deref(), Some("left stays"));
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.type_text("right");
    assert_eq!(copy(&mut rig).as_deref(), Some("right"));
    click(&mut rig, fields[0]);
    assert_eq!(copy(&mut rig).as_deref(), Some("left stays"));
    rig.click_label("Composers");
    rig.click_label("Controls");
    // typing on navigation must not be redirected into a background field.
    rig.type_text("not a field");
    click(&mut rig, fields[0]);
    assert_eq!(copy(&mut rig).as_deref(), Some("left stays"));
    click(&mut rig, fields[1]);
    assert_eq!(copy(&mut rig).as_deref(), Some("right"));
    rig.click_label("Reset");
    for id in fields {
        click(&mut rig, id);
        rig.type_text("fresh");
        assert_eq!(copy(&mut rig).as_deref(), Some("fresh"));
    }
    assert_rests(&mut rig, "retained control fields");
    assert_eq!(bus.sent(), []);
}

#[test]
fn specimen_widget_identity_survives_stacking_columns() {
    let (mut rig, _) = gallery();
    let wide = field(&rig, "Plan").0;
    rig.resize(640.0, 900.0);
    assert_eq!(
        field(&rig, "Plan").0,
        wide,
        "stacking must retain the same field identity"
    );
}

#[test]
fn clicking_a_model_choice_returns_typing_to_its_composer() {
    let (mut rig, bus) = gallery();
    rig.click_label("codex / gpt-6.1-terra");
    rig.type_text("Draft after choosing a model");
    rig.enter(false);
    assert_in_specimen(
        &rig,
        "Slash commands",
        "Message accepted locally; no request sent.",
    );
    assert_eq!(bus.sent(), []);
}

#[test]
fn message_mode_returns_typing_to_the_saved_question_draft() {
    let (mut rig, bus) = gallery();
    rig.click_label("Message mode");
    rig.type_text(" More context.");
    rig.enter(false);
    assert_in_specimen(
        &rig,
        "Question · saved draft",
        "Message accepted locally; no request sent.",
    );
    assert_eq!(bus.sent(), []);
}

#[test]
fn a_choice_routes_text_queued_before_its_release_frame_to_its_own_composer() {
    use ev_host::{Button, Event, Modifiers, Pointer, PointerKind, TextEvent, Time};
    let (mut rig, bus) = gallery();
    let geometry = rig.script.handler().geometry();
    let field = geometry
        .iter()
        .find(|node| {
            node.role() == Role::TextField && node.label() == "Send a message, or / for commands"
        })
        .expect("idle field")
        .rect();
    rig.click(field.x + field.w / 2.0, field.y + field.h / 2.0);
    rig.type_text("Previous draft");
    let point = rig
        .center_of("codex / gpt-6.1-terra")
        .expect("choice in another composer");
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(Pointer {
            kind,
            position: (point.x, point.y),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::default(),
        }));
    }
    rig.send(Event::Text(
        TextEvent::Commit("native draft".into()),
        Time::default(),
    ));
    rig.pump();
    rig.enter(false);
    assert_in_specimen(
        &rig,
        "Slash commands",
        "Message accepted locally; no request sent.",
    );
    assert_eq!(bus.sent(), []);
}

#[test]
fn attachment_variations_preserve_drafts_and_block_only_local_acceptance() {
    let (mut rig, bus) = gallery();
    let draft = "Keep the input simple.\nPreserve the useful context.";
    for (variation, reason) in [
        ("Uploading", "screenshot.png is still uploading"),
        (
            "Failed",
            "screenshot.png did not upload. Retry it or remove it.",
        ),
    ] {
        rig.click_label(variation);
        rig.enter(false);
        assert_in_specimen(&rig, "Draft", reason);
        assert_eq!(copy_draft(&mut rig, "Draft"), draft);
        assert_cards_fit(&rig);
        assert_rests(&mut rig, "frozen attachment variation");
    }
    rig.click_label("Retry");
    assert_in_specimen(&rig, "Draft", "Preparing");
    assert_in_specimen(&rig, "Draft", "Retry simulated locally; no upload started.");
    assert_eq!(copy_draft(&mut rig, "Draft"), draft);
    rig.click_label("Remove");
    rig.click_label("Plain");
    rig.enter(false);
    assert_in_specimen(&rig, "Draft", "Message accepted locally; no request sent.");
    rig.click_label("Uploading");
    rig.click_label("Reset");
    assert!(rig.rect_of("62%").is_none());
    assert_eq!(copy_draft(&mut rig, "Draft"), draft);
    assert_eq!(bus.sent(), []);
}

#[test]
fn staged_settings_distinguish_duplicate_provider_models_and_effort() {
    let (mut rig, bus) = gallery();
    rig.click_label("Uploading");
    rig.click_label("Staged");
    assert_in_specimen(
        &rig,
        "Slash commands",
        "Next message uses example / gpt-6.1-sol / low.",
    );
    assert_cards_fit(&rig);
    rig.type_text("/model gpt-6.1-sol");
    assert!(rig.rect_of("codex / gpt-6.1-sol").is_some());
    assert!(rig.rect_of("example / gpt-6.1-sol").is_some());
    rig.click_label("codex / gpt-6.1-sol");
    assert_in_specimen(
        &rig,
        "Slash commands",
        "Next message uses codex / gpt-6.1-sol / low.",
    );
    rig.click_label("Choices");
    assert!(rig.rect_of("codex / gpt-6.1-terra").is_some());
    rig.click_label("Reset");
    assert!(rig.rect_of("codex / gpt-6.1-terra").is_some());
    assert_rests(&mut rig, "restored settings choices");
    assert_eq!(bus.sent(), []);
}

#[test]
fn staged_control_routes_immediate_typing_to_its_own_field() {
    use ev_host::{Button, Event, Modifiers, Pointer, PointerKind, TextEvent, Time};
    let (mut rig, bus) = gallery();
    let (_, idle) = field(&rig, "Idle");
    rig.click(idle.x + idle.w / 2.0, idle.y + idle.h / 2.0);
    rig.type_text("Previous draft");
    let point = rig.center_of("Staged").expect("variation control");
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(Pointer {
            kind,
            position: (point.x, point.y),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::default(),
        }));
    }
    rig.send(Event::Text(
        TextEvent::Commit("native draft".into()),
        Time::default(),
    ));
    rig.pump();
    assert_eq!(copy_draft(&mut rig, "Slash commands"), "native draft");
    assert_eq!(copy_draft(&mut rig, "Idle"), "Previous draft");
    assert_eq!(bus.sent(), []);
}

#[test]
fn live_controls_keep_local_choices_and_reset_every_specimen() {
    use ev_host::{Key, Modifiers};
    let (mut rig, bus) = gallery();
    rig.click_label("Controls");
    rig.click_label("Toggle local icon");
    assert!(rig.rect_of("Icon on locally").is_some());
    rig.click_label("Edit");
    assert!(rig.rect_of("Selected: Edit").is_some());
    // the next real control, rather than a forced appearance, owns Tab/Space.
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.key(Key::Space, Modifiers::NONE, code::SPACE);
    assert!(rig.rect_of("Selected: Compare").is_some());
    rig.click_label("Required field");
    rig.type_text("A valid label");
    assert!(rig.rect_of("A label is required.").is_none());
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("A valid label")
    );
    rig.click_label("Light");
    rig.click_label("Composers");
    rig.click_label("Controls");
    assert!(rig.rect_of("Selected: Compare").is_some());
    assert!(rig.rect_of("Icon on locally").is_some());
    assert!(rig.rect_of("A label is required.").is_none());
    rig.click_label("Reset");
    assert!(!rig.desk().dark(), "reset preserves the palette");
    assert!(rig.rect_of("Selected: Read").is_some());
    assert!(rig.rect_of("Icon off locally").is_some());
    assert!(rig.rect_of("A label is required.").is_some());
    rig.click_label("Required field");
    rig.type_text("Fresh");
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("Fresh"));
    assert_rests(&mut rig, "the live control specimens");
    assert_eq!(bus.sent(), []);
}

#[test]
fn controls_fit_wide_and_stack_without_horizontal_overflow() {
    let (mut rig, _) = gallery();
    rig.click_label("Controls");
    let labels = [
        "First field",
        "Second field",
        "Required field",
        "Toggle local icon",
        "Read",
        "Edit",
        "Compare",
        "A label is required.",
        "Secondary text · TEXT_2 on FILL_3 over BG_SIDE",
    ];
    for (width, wide) in [(1400.0, true), (400.0, false)] {
        rig.resize(width, 900.0);
        for label in labels {
            let (x, y, w, h) = rig.rect_of(label).unwrap_or_else(|| panic!("no {label}"));
            assert!(
                x >= 0.0 && x + w <= width,
                "{label} overflows {width}: {x}, {w}"
            );
            if wide {
                assert!(
                    y >= 0.0 && y + h <= 900.0,
                    "{label} needs scrolling at wide size: {y}, {h}"
                );
            }
        }
    }
    // the narrow page scrolls to the real controls and the final reference.
    rig.send(ev_host::Event::Scroll(
        ev_host::Scroll::new((0.0, -1200.0), ev_host::ScrollUnit::Pixels)
            .with_position((200.0, 700.0)),
    ));
    rig.pump();
    let (_, y, _, h) = rig
        .rect_of("Secondary text · TEXT_2 on FILL_3 over BG_SIDE")
        .unwrap();
    assert!(
        y >= 0.0 && y + h <= 900.0,
        "narrow reference unreachable: {y}, {h}"
    );
}

#[test]
fn history_opens_worktree_rows_in_the_stacked_reader() {
    let (mut rig, _) = gallery();
    rig.click_label("Changes");
    assert!(rig.rect_of("Compare").is_none());
    let (_, unstaged, _, _) = rig.rect_of("Unstaged changes").unwrap();
    let (_, staged, _, _) = rig.rect_of("Staged changes").unwrap();
    let (_, head, _, _) = rig.rect_of("desk: open commits as tabs").unwrap();
    assert!(unstaged < staged && staged < head);

    // uncommitted work is selected first: a click on its row opens it
    rig.click_label("Unstaged changes");
    assert!(rig.rect_of("Jump to file").is_some());
    assert!(rig.rect_of("View more").is_none());
    rig.click_label("Back to Changes");
    rig.click_label("Staged changes");
    assert!(
        rig.rect_of("Jump to file").is_none(),
        "selected, not opened"
    );
    rig.click_label("Staged changes");
    assert!(rig.rect_of("Jump to file").is_some());
    assert!(rig.rect_of("Copy full commit SHA c4a2b75").is_none());
}

#[test]
fn history_divider_resizes_the_inspector() {
    use ev_host::{Event, Pointer, PointerKind};

    let (mut rig, _) = gallery();
    rig.resize(1400.0, 700.0);
    rig.click_label("Changes");
    let inspector = |rig: &Rig| rig.rect_of("Open as tab").unwrap().0;
    let initial = inspector(&rig);
    let start = (initial - 19.0, 360.0);
    let end = (start.0 - 120.0, start.1);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Down, start)));
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, end)));
    rig.pump();
    assert!((inspector(&rig) - (initial - 120.0)).abs() < 1.0);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Up, end)));
    rig.pump();
    assert!((inspector(&rig) - (initial - 120.0)).abs() < 1.0);
    rig.resize(750.0, 700.0);
    assert!(rig.rect_of("Open as tab").is_none());
    rig.resize(1400.0, 700.0);
    assert!((inspector(&rig) - (initial - 120.0)).abs() < 1.0);
}

#[test]
fn history_scrolls_the_body_and_file_rows_in_one_inspector() {
    use ev_host::{Event, Scroll, ScrollUnit};

    let (mut rig, _) = gallery();
    rig.resize(1400.0, 420.0);
    rig.click_label("Changes");
    rig.click_label("History");
    rig.click_label("desk: open commits as tabs");
    let short = "desk: compare two refs";
    let list = rig.rect_of(short).unwrap();
    let action = rig.rect_of("Open as tab").unwrap();
    let inspector = rig.center_of("Open as tab").unwrap();
    let scroll = |rig: &mut Rig, delta| {
        rig.send(Event::Scroll(
            Scroll::new((0.0, delta), ScrollUnit::Pixels).with_position((inspector.x, inspector.y)),
        ));
        rig.pump();
    };
    scroll(&mut rig, -120.0);
    rig.click_label("View more");
    assert!(rig.rect_of("View less").is_some());
    scroll(&mut rig, -1200.0);
    assert_ne!(rig.rect_of("Open as tab").unwrap(), action);
    assert_eq!(rig.rect_of(short).unwrap(), list);
    let file = "docs/ev-desk/changes.md";
    assert!(
        rig.script
            .handler()
            .geometry()
            .iter()
            .any(|node| { node.label() == file && !node.clip().intersect(node.rect()).is_empty() })
    );

    // Worktree status rows can push this commit below the short viewport.
    let history_list = rig.center_of("Unstaged changes").unwrap();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -120.0), ScrollUnit::Pixels)
            .with_position((history_list.x, history_list.y)),
    ));
    rig.pump();
    let short_center = rig.center_of(short).unwrap();
    assert!(rig.script.handler().geometry().iter().any(|node| {
        node.label() == short
            && node.rect().contains(short_center)
            && node.clip().contains(short_center)
    }));
    rig.click_label(short);
    assert!(rig.rect_of("View less").is_none());
    assert!(rig.rect_of("View more").is_none());
    assert!(rig.rect_of("  Preserve their object IDs.").is_some());
    scroll(&mut rig, -1200.0);
    rig.click_label(file);
    assert!(rig.rect_of("Back to Changes").is_some());
    assert!(rig.rect_of("Copy full commit SHA 2b3f196").is_some());
}

#[test]
fn keyboard_file_jump_keeps_the_commit_reader_navigable() {
    use ev_host::{Key, Modifiers};

    let (mut rig, _) = gallery();
    rig.resize(1000.0, 500.0);
    rig.click_label("Changes");
    rig.click_label("Open sample commit");

    let intro = |rig: &Rig| {
        rig.script
            .handler()
            .geometry()
            .iter()
            .find(|node| {
                node.label() == "Keep a commit's file and reading position while switching tabs."
            })
            .expect("commit intro")
            .clip()
    };
    let initial = intro(&rig);
    assert!(!initial.is_empty());

    rig.click_label("Jump to file");
    // Traverse Unified, Split, the first file, then the second file.
    for _ in 0..4 {
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    }
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert!(rig.rect_of("docs/ev-desk/changes.md").is_none());
    assert_ne!(intro(&rig), initial, "the keyboard jump moved the reader");

    rig.key(Key::Home, Modifiers::NONE, code::HOME);
    assert_eq!(intro(&rig), initial, "Home still reaches the commit reader");
}

#[test]
fn the_home_prefix_list_keeps_focus_in_the_message() {
    use ev_host::{Key, Modifiers};

    let (mut rig, _) = gallery_at(Section::Home);
    rig.pump();
    // into the message, right of its text: the caret at its end
    let chips = rig.rect_of("Add context").expect("the + of the chips");
    rig.click(chips.0 + 500.0, chips.1 + 44.0);
    assert!(
        rig.rect_of("gh-pr:").is_some(),
        "a bare @ lists the prefixes"
    );
    // down lights gh-pr:, tab inserts it without leaving the field
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    assert!(
        rig.rect_of("GitHub pull request").is_some(),
        "tab inserted the lit prefix"
    );
    rig.type_text("cirocosta/ev#5");
    assert!(rig.rect_of("GitHub pull request #5").is_some());
    // tab attaches it: it becomes a pill in the text and the strip closes
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    assert!(
        rig.rect_of("GitHub pull request #5").is_none(),
        "tab attaches a ready token"
    );
    // undo turns the pill back into the token it was, which reads again
    rig.cmd('z', code::Z);
    assert!(
        rig.rect_of("GitHub pull request #5").is_some(),
        "undo brings the token back"
    );
}

#[test]
fn a_resting_pointer_leaves_the_prefix_lists_arrow_keys_alone() {
    use ev_host::{Event, Key, Modifiers, Pointer, PointerKind};

    let (mut rig, _) = gallery_at(Section::Home);
    rig.pump();
    let chips = rig.rect_of("Add context").expect("the + of the chips");
    rig.click(chips.0 + 500.0, chips.1 + 44.0);
    // the pointer comes to rest on gh-pr:, which lights it
    let (x, y, w, h) = rig.rect_of("gh-pr:").expect("the prefix list");
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (x + w / 2.0, y + h / 2.0),
    )));
    rig.pump();
    // down moves past it to jira:, and the still pointer does not take
    // the light back
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    rig.pump();
    rig.pump();
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    assert!(
        rig.rect_of("Jira ticket").is_some(),
        "tab inserted jira:, the row down lit"
    );
}

#[test]
fn a_broken_reference_pasted_with_enter_in_one_frame_does_not_start() {
    use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, TextEvent, Time};

    let (mut rig, _) = gallery_at(Section::Home);
    rig.pump();
    let chips = rig.rect_of("Add context").expect("the + of the chips");
    rig.click(chips.0 + 500.0, chips.1 + 44.0);
    // the scene's bare @ becomes a broken pull request, then Enter, all
    // before one frame runs
    rig.send(Event::Text(
        TextEvent::Commit("gh-pr:cirocosta/ev#tip ".to_owned()),
        Time::default(),
    ));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Enter)
            .with_modifiers(Modifiers::NONE)
            .with_code(code::RETURN),
    ));
    rig.pump();
    assert!(rig.rect_of("Would start").is_none(), "nothing started");
    assert!(rig.rect_of("Fix the red reference, or esc on it").is_some());
}

#[test]
fn start_is_refused_with_a_broken_reference_under_the_caret() {
    let (mut rig, _) = gallery_at(Section::Home);
    rig.pump();
    let chips = rig.rect_of("Add context").expect("the + of the chips");
    rig.click(chips.0 + 500.0, chips.1 + 44.0);
    // the caret stays in the token: it is not drawn red, but Start refuses
    rig.type_text("gh-pr:cirocosta/ev#tip");
    assert!(rig.rect_of("Fix the red reference, or esc on it").is_some());
    rig.click_label("Start");
    assert!(rig.rect_of("Would start").is_none(), "nothing started");
}

#[test]
fn history_prefix_does_not_jump_when_old_commits_mount() {
    use ev_host::{Event, Scroll, ScrollUnit};

    let (mut rig, _) = gallery();
    rig.resize(1400.0, 420.0);
    rig.click_label("Changes");
    rig.click_label("History");
    let anchor = rig.center_of("Unstaged changes").unwrap();
    let scroll = |rig: &mut Rig, delta| {
        rig.send(Event::Scroll(
            Scroll::new((0.0, delta), ScrollUnit::Pixels).with_position((anchor.x, anchor.y)),
        ));
        rig.pump();
    };
    scroll(&mut rig, -210.0);
    let assert_scroll = |rig: &mut Rig, label, delta| {
        let before = rig.rect_of(label).unwrap().1;
        scroll(rig, delta);
        let after = rig.rect_of(label).unwrap().1;
        assert!(
            (after - before - delta).abs() < 1.0,
            "{label}: scrolled {delta}, before={before}, after={after}"
        );
    };
    assert_scroll(&mut rig, "Synthetic older commit 1", -20.0);
    // Cross the point at which all three worktree controls leave overscan.
    scroll(&mut rig, -112.0);
    assert_scroll(&mut rig, "Synthetic older commit 5", -20.0);
    assert_scroll(&mut rig, "Synthetic older commit 5", 20.0);
}
