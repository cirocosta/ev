use std::io::{BufReader, ErrorKind};
use std::ops::ControlFlow;

use super::lines;
use crate::Error;

fn decoded(body: &[u8], capacity: usize) -> (Vec<String>, Error) {
    let mut seen = Vec::new();
    let error = lines(
        BufReader::with_capacity(capacity, body),
        "fixture",
        &mut |line| Ok(Some(line.to_string())),
        &mut |line| {
            seen.push(line);
            ControlFlow::Continue(())
        },
    )
    .unwrap_err();
    (seen, error)
}

#[test]
fn line_delivery_preserves_crlf_lone_cr_and_unicode_blanks() {
    let text = "one\r\n\r\n\u{2003}\nsecond\r\r\nlast\r";
    for capacity in [1, 3, 8192] {
        let (seen, _) = decoded(text.as_bytes(), capacity);
        assert_eq!(seen, ["one", "second\r", "last\r"]);
    }
}

#[test]
fn invalid_utf8_stops_before_later_lines() {
    let (seen, error) = decoded(b"ok\n\xff\nlater\n", 1);
    assert_eq!(seen, ["ok"]);
    assert!(matches!(error, Error::Io(error) if error.kind() == ErrorKind::InvalidData));
}

#[test]
fn handler_stop_does_not_decode_the_next_line() {
    let result = lines(
        BufReader::with_capacity(8192, &b"ok\n\xff\n"[..]),
        "fixture",
        &mut |line| Ok(Some(line.to_string())),
        &mut |line| {
            assert_eq!(line, "ok");
            ControlFlow::Break(())
        },
    );
    assert!(result.is_ok());
}

#[test]
fn decoder_failure_stops_delivery() {
    let mut calls = 0;
    let error = lines::<()>(
        &b"first\nsecond\n"[..],
        "fixture",
        &mut |_| {
            calls += 1;
            Err(Error::Decode("fixture failure".to_string()))
        },
        &mut |()| panic!("a failed decode cannot deliver a signal"),
    )
    .unwrap_err();
    assert_eq!(calls, 1);
    assert!(matches!(error, Error::Decode(message) if message == "fixture failure"));
}

#[test]
fn large_valid_line_does_not_limit_following_records() {
    let large = "x".repeat(1 << 20);
    let text = format!("{large}\r\nsmall\nend\n");
    let (seen, _) = decoded(text.as_bytes(), 8192);
    assert_eq!(seen, [large.as_str(), "small", "end"]);
}
