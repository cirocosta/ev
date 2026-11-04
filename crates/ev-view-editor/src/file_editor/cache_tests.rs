use super::*;

#[ev_gui::test]
fn unchanged_rows_reuse_their_display_maps(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx
        .add_window_view(|_, cx| FileEditor::new("package main\n\nfunc main() {}\n".into(), 1, cx));
    cx.run_until_parked();
    let old = editor.update(cx, |editor, cx| {
        cx.notify();
        editor.shaped.take().unwrap()
    });
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        let new = editor.shaped.as_ref().unwrap();
        assert!(std::ptr::eq(
            old.lines[0].map.as_ptr(),
            new.lines[0].map.as_ptr()
        ));
    });
}
