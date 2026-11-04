use std::io::{Cursor, ErrorKind};

use super::read_line;

#[test]
fn metadata_trimming_preserves_the_original_text_contract() {
    for (text, expected) in [
        ("value\r\n", "value"),
        ("value\r\r\n", "value"),
        ("界e\u{301}\r\n", "界e\u{301}"),
        (" \tvalue \t\r\n", " \tvalue \t"),
        ("\r\n", ""),
    ] {
        assert_eq!(
            read_line(&mut Cursor::new(text.as_bytes())).unwrap(),
            expected
        );
    }
}

#[test]
fn raw_metadata_limit_precedes_trimming() {
    let limit = 16 << 10;
    let accepted = "\r".repeat(limit - 1) + "\n";
    assert_eq!(
        read_line(&mut Cursor::new(accepted.as_bytes())).unwrap(),
        ""
    );
    let rejected = "\r".repeat(limit) + "\n";
    let error = read_line(&mut Cursor::new(rejected.as_bytes())).unwrap_err();
    assert!(error.to_string().contains("exceeds 16 KiB"));
}

#[test]
fn metadata_eof_and_utf8_errors_are_preserved() {
    for text in ["", "value", "value\r"] {
        let error = read_line(&mut Cursor::new(text.as_bytes())).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
        assert!(error.to_string().contains("connection closed"));
    }
    let error = read_line(&mut Cursor::new(&b"\xff\n"[..])).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
}
