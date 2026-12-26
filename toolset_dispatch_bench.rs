use std::{collections::BTreeMap, hint::black_box, path::PathBuf, sync::atomic::AtomicBool, time::Instant};
use ev_protocol::model::ToolCall;
use ev_tools::ToolSet;
use serde_json::json;

fn call(name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {id: "bench".into(), name: name.into(), arguments: args}
}
fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("fixture root"));
    let count: usize = args.next().expect("repetitions").parse().unwrap();
    let mode = args.next().expect("mode");
    let tools = black_box(ToolSet::new(root, BTreeMap::new()));
    let edit = call("edit_file", json!({"path":"file", "old_string":"one", "new_string":"two"}));
    let link = call("edit_file", json!({"path":"link", "old_string":"one", "new_string":"two"}));
    let read = call("read_file", json!({"path":"file","start_line":1,"line_count":1}));
    let plan = call("plan", json!({"title":"bench", "steps":[{"text":"step","status":"in_progress"}]}));
    let cancel = AtomicBool::new(false);
    let denied = AtomicBool::new(true);
    let calls = [&edit, &link, &read, &plan];
    let start = Instant::now();
    let mut checksum = 0usize;
    for i in 0..count {
        let c = black_box(calls[i % calls.len()]);
        let t = black_box(&tools);
        match mode.as_str() {
            "classify" => {
                checksum = checksum.wrapping_add(black_box(t.local_file_mutation(c)) as usize);
                checksum = checksum.wrapping_add(black_box(t.failure_is_definite(&c.name)) as usize);
            }
            "effect" => {
                let c = black_box(if i % 2 == 0 { &edit } else { &link });
                let text = t.effect(c).unwrap().unwrap();
                checksum = checksum.wrapping_add(black_box(text.len()));
            }
            "dispatch" => {
                let result = t.execute(black_box(&plan), &cancel);
                assert!(!result.failed);
                checksum = checksum.wrapping_add(black_box(result.text.len()));
            }
            "structured_read" => {
                let (result, data) = t.execute_structured(black_box(&read), &cancel);
                assert!(!result.failed);
                checksum = checksum.wrapping_add(black_box(result.text.len()));
                black_box(data);
            }
            "cancelled" => {
                let result = t.execute(c, &denied);
                assert!(result.failed);
                checksum = checksum.wrapping_add(black_box(result.text.len()));
            }
            _ => panic!("wrong mode"),
        }
    }
    let ns = start.elapsed().as_nanos();
    println!("{mode} {count} {ns} {checksum} {}", std::mem::size_of::<ToolSet>());
}
