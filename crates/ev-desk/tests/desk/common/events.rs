//! The journal builder of the staged feeds, for window tests that need
//! rows the plain [`super::journal`] does not make.

// the targets that share this module do not all use it
#![allow(unused_imports)]

pub use ev_desk::staged_feed::Journal;

/// Two finished turns whose calls make one group each: the first reads
/// `first` files, the second two. The last file of the first group is
/// `last`.
pub fn two_groups(first: usize) -> Journal {
    use serde_json::json;
    let mut j = Journal::new(json!({}));
    let mut secs = 0;
    for (turn, prompt, count) in [("t1", "Read them.", first), ("t2", "And these.", 2)] {
        let input = format!("i-{turn}");
        j.push(
            secs,
            "input",
            json!({"id": input, "text": prompt, "mode": "queue"}),
        );
        j.push(secs, "turn.start", json!({"id": turn}));
        j.push(
            secs,
            "message",
            json!({"role": "user", "text": prompt, "input": input}),
        );
        for n in 1..=count {
            let path = if n == count {
                "/w/last".to_owned()
            } else {
                format!("/w/file-{n}")
            };
            j.call(
                secs + 1,
                &format!("{turn}-{n}"),
                "read_file",
                json!({"path": path}),
                json!({"text": format!("note {n} of {turn}")}),
            );
        }
        j.push(
            secs + 2,
            "message",
            json!({"role": "assistant", "text": format!("Read, says {turn}.")}),
        );
        j.push(secs + 3, "turn.end", json!({"id": turn, "status": "done"}));
        secs += 10;
    }
    j
}
