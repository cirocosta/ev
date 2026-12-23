//! A conversation typed and spoken in one feed, light and dark, wide and
//! narrow, and with the pointer on a message the voice handed over.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_host::{Event, Pointer, PointerKind};
use ev_live::row::{Role, RowBody};
use serde_json::{Value, json};

use super::offscreen::Window;
use crate::{app::Setup, staged, staged_feed::Journal};

fn journal() -> String {
    let said = |id: &str, role: &str, text: &str| -> Value {
        json!({"action":"utterance","room":"r","generation":1,"utterance_id":id,"role":role,"text":text})
    };
    let edge = |action: &str| json!({"action":action,"room":"r","generation":1});
    let user = |text: &str, input: &str| json!({"role":"user","text":text,"input":input});
    let answer = |text: &str| json!({"role":"assistant","text":text});
    let ask = "Do that, and run it ten times.";
    let mut log = Journal::new(json!({}));
    log.push(1, "turn.start", json!({"id":"t1"}))
        .push(1, "message", user("Why did the archive test fail?", ""))
        .push(5, "message", answer("The test waits 2 seconds for the archive to close, and the close took 2.4 on that run. Nothing is broken; the limit is too tight."))
        .push(6, "turn.end", json!({"id":"t1","status":"done"}))
        .push(10, "voice", edge("start"))
        .push(14, "voice", said("1", "user", " Is there a better way than waiting longer, one that would not make every run of the suite slower than it has to be?"))
        .push(18, "voice", said("2", "assistant", " There is. The archive tells us when it closes, so the test can wait for that instead."))
        .push(24, "voice", said("3", "user", ask))
        .push(24, "input", json!({"id":"in1","text":"context","mode":"steer","voice":{"request":"in1","human":ask,"revision":1}}))
        .push(24, "turn.start", json!({"id":"t2"}))
        .push(24, "message", user("context", "in1"))
        .push(26, "voice", said("4", "assistant", "On it."))
        .push(30, "message", user("and keep the old limit as an upper bound", ""))
        .push(34, "message", answer("All ten runs passed."))
        .push(35, "turn.end", json!({"id":"t2","status":"done"}))
        .push(38, "voice", said("5", "user", "Great, thanks."))
        .push(40, "voice", edge("end"));
    log.text()
}

#[test]
#[ignore = "offscreen appearance capture; EV_VOICE_CAPTURE names the output directory"]
fn voice_captures() {
    let output = std::env::var_os("EV_VOICE_CAPTURE").expect("capture directory");
    let output = std::path::Path::new(&output);
    std::fs::create_dir_all(output).unwrap();
    for (size, width) in [("wide", 960), ("narrow", 420)] {
        for (ink, dark) in [("light", false), ("dark", true)] {
            let (source, key) = staged::single(
                staged::read(&journal()),
                "Archive test",
                ev_live::SessionStatus::Idle,
            );
            let mut setup = Setup::new(Arc::new(source));
            setup.clock = crate::showcase::clock();
            let mut window = Window::new(setup, width, 900, dark);
            window.desk().open_session(&key);
            let deadline = Instant::now() + Duration::from_secs(5);
            let delegated = loop {
                window.draw();
                let row = window.desk().feed().and_then(|feed| {
                    let rows = &feed.snapshot().rows;
                    rows.iter()
                        .find(|row| {
                            matches!(&*row.body, RowBody::Text(block)
                                if block.role == Role::User && block.from_voice)
                        })
                        .map(|row| row.id.0)
                });
                if let Some(row) = row {
                    break row;
                }
                assert!(Instant::now() < deadline, "the conversation is not shown");
                std::thread::sleep(Duration::from_millis(5));
            };
            window.draw();
            window.draw();
            window.save(output, &format!("{size}-{ink}"));
            let rect = window
                .desk()
                .feed()
                .and_then(|feed| feed.view().surface().row_rect(delegated))
                .expect("the delegated message on screen");
            window.send(Event::Pointer(Pointer::new(
                PointerKind::Moved,
                (rect.x + rect.w / 2.0, rect.y + rect.h - 16.0),
            )));
            for _ in 0..3 {
                window.draw();
            }
            window.save(output, &format!("{size}-{ink}-hover"));
        }
    }
}
