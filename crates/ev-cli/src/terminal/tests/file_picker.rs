use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn cancelling_a_workspace_path_search_keeps_the_draft_and_caret() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.controller = "other".into();
    ui.draft.set("Compare\n before 界");
    ui.key(KeyCode::Home.into()).unwrap();
    let prompt = ui.paint_prompt();
    ui.key_read(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        prompt,
    )
    .unwrap();
    let query = ui.paint_prompt();
    ui.update(Update::Terminal(
        TerminalEvent::Paste("basil".into()),
        query,
    ))
    .unwrap();
    assert_eq!(&*ui.draft, "Compare\n before 界");
    ui.key_read(KeyCode::Esc.into(), query).unwrap();
    ui.paint_prompt();
    ui.paste("here");
    assert_eq!(&*ui.draft, "Compare\nhere before 界");
    assert!(ui.history.is_empty());
    assert_eq!(ui.controller, "other");
}
