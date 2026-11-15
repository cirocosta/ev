//! A file's final newline is not a line: it is shown as none and written
//! back as it was read.

use ev_edit::doc::Document;

#[test]
fn a_file_with_a_final_newline_has_no_phantom_last_line() {
    let d = Document::new("a\nb\n");
    assert_eq!(d.buffer().line_count(), 2);
    assert_eq!(d.text(), "a\nb\n");
    assert!(!d.dirty());
}

#[test]
fn appending_a_line_at_the_end_keeps_the_final_newline() {
    let mut d = Document::new("a\nb\n");
    d.vim_keys("Go# edited<esc>");
    assert_eq!(d.text(), "a\nb\n# edited\n");
}

#[test]
fn a_file_without_a_final_newline_is_saved_without_one() {
    let mut d = Document::new("a\nb");
    assert_eq!(d.text(), "a\nb");
    d.vim_keys("Gox<esc>");
    assert_eq!(d.text(), "a\nb\nx");
}

#[test]
fn crlf_files_keep_their_terminators_and_the_final_one() {
    let mut d = Document::new("a\r\nb\r\n");
    assert_eq!(d.buffer().line_count(), 2);
    d.vim_keys("Gox<esc>");
    assert_eq!(d.text(), "a\r\nb\r\nx\r\n");
    assert_eq!(Document::new("a\r\nb").text(), "a\r\nb");
}

#[test]
fn empty_and_blank_files_round_trip() {
    for text in ["", "\n", "\n\n", "\r\n", "a", "a\n\n"] {
        assert_eq!(Document::new(text).text(), text, "{text:?}");
    }
    assert_eq!(Document::new("\n").buffer().line_count(), 1);
}

#[test]
fn a_reload_keeps_the_rule() {
    let mut d = Document::new("");
    d.load("x\ny\n", 2);
    assert_eq!(d.text(), "x\ny\n");
    assert_eq!(d.line(), 1);
    d.load("x\ny", 1);
    assert_eq!(d.text(), "x\ny");
}

#[test]
fn a_one_line_crlf_file_keeps_its_ending_for_the_lines_added() {
    let mut d = Document::new("a\r\n");
    d.vim_keys("Gox<esc>");
    assert_eq!(d.text(), "a\r\nx\r\n");
}
