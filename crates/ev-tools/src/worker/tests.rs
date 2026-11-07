use super::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;

/// A worker served on a thread over pipes, as `kubectl exec` would relay it.
fn link(directory: PathBuf, connects: &Arc<AtomicUsize>) -> std::io::Result<Link> {
    connects.fetch_add(1, Ordering::Relaxed);
    let (call_reader, call_writer) = std::io::pipe()?;
    let (reply_reader, reply_writer) = std::io::pipe()?;
    std::thread::spawn(move || {
        serve(
            ToolSet::new(directory, BTreeMap::new()),
            BufReader::new(call_reader),
            reply_writer,
        );
    });
    Ok(Link {
        reader: Box::new(BufReader::new(reply_reader)),
        writer: Box::new(call_writer),
        guard: Box::new(()),
    })
}

fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: "c".into(),
        name: name.into(),
        arguments,
    }
}

fn remote() -> (tempfile::TempDir, Arc<Remote>, Arc<AtomicUsize>) {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path().to_path_buf();
    let connects = Arc::new(AtomicUsize::new(0));
    let counter = connects.clone();
    let remote = Remote::new(move || link(directory.clone(), &counter));
    (dir, Arc::new(remote), connects)
}

#[test]
fn core_tools_run_in_the_worker_and_others_stay_local() {
    let (dir, remote, connects) = remote();
    // the session's own directory differs; core tools must not touch it.
    let local = tempfile::tempdir().unwrap();
    let tools =
        ToolSet::new(local.path().to_path_buf(), BTreeMap::new()).with_runner(remote.clone());
    let never = AtomicBool::new(false);
    let wrote = tools.execute(
        &call("write_file", json!({"path":"notes.md","content":"hello\n"})),
        &never,
    );
    assert!(!wrote.failed, "{}", wrote.text);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("notes.md")).unwrap(),
        "hello\n"
    );
    assert!(!local.path().join("notes.md").exists());
    let read = tools.execute(&call("read_file", json!({"path":"notes.md"})), &never);
    assert!(read.text.contains("hello"), "{}", read.text);
    let shell = tools.execute(
        &call(
            "shell",
            json!({"action":"run","command":"echo from-worker; pwd"}),
        ),
        &never,
    );
    assert!(shell.text.contains("from-worker"), "{}", shell.text);
    assert!(shell.facts.is_some());
    let plan = tools.execute(
        &call(
            "plan",
            json!({"title":"t","steps":[{"text":"a","status":"pending"}]}),
        ),
        &never,
    );
    assert!(!plan.failed, "{}", plan.text);
    assert_eq!(connects.load(Ordering::Relaxed), 1);
}

#[test]
fn concurrent_calls_get_their_own_results_and_cancellation_reaches_the_worker() {
    let (_dir, remote, _) = remote();
    let slow = {
        let remote = remote.clone();
        std::thread::spawn(move || {
            let cancelled = Arc::new(AtomicBool::new(false));
            let flag = cancelled.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                flag.store(true, Ordering::Release);
            });
            let started = std::time::Instant::now();
            let result = remote
                .run(
                    &call(
                        "shell",
                        json!({"action":"run","command":"sleep 20","yield_ms":20000}),
                    ),
                    &cancelled,
                    Returns::Text,
                )
                .unwrap()
                .0;
            (started.elapsed(), result)
        })
    };
    let never = AtomicBool::new(false);
    for n in 0..8 {
        let result = remote
            .run(
                &call(
                    "shell",
                    json!({"action":"run","command":format!("echo {n}")}),
                ),
                &never,
                Returns::Text,
            )
            .unwrap()
            .0;
        assert!(result.text.contains(&n.to_string()), "{}", result.text);
    }
    let (elapsed, _) = slow.join().unwrap();
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    assert!(!remote.shells().is_empty());
}

#[test]
fn a_lost_worker_fails_its_calls_and_the_next_call_reconnects() {
    let dir = tempfile::tempdir().unwrap();
    let connects = Arc::new(AtomicUsize::new(0));
    let counter = connects.clone();
    // the first connection's worker never answers and then goes away.
    let remote = Remote::new(move || {
        if counter.fetch_add(1, Ordering::Relaxed) == 0 {
            let (reader, writer) = std::io::pipe()?;
            let (calls, sink) = std::io::pipe()?;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop((writer, calls));
            });
            return Ok(Link {
                reader: Box::new(BufReader::new(reader)),
                writer: Box::new(sink),
                guard: Box::new(()),
            });
        }
        link(dir.path().to_path_buf(), &Arc::new(AtomicUsize::new(0)))
    });
    let never = AtomicBool::new(false);
    let lost = remote
        .run(
            &call("shell", json!({"action":"run","command":"true"})),
            &never,
            Returns::Text,
        )
        .unwrap_err();
    assert!(lost.0.contains("lost"), "{}", lost.0);
    let result = remote
        .run(
            &call("shell", json!({"action":"run","command":"echo back"})),
            &never,
            Returns::Text,
        )
        .unwrap()
        .0;
    assert!(result.text.contains("back"), "{}", result.text);
    assert_eq!(connects.load(Ordering::Relaxed), 2);
}

#[test]
fn reserved_shell_ids_reach_every_new_worker() {
    let (_dir, remote, _) = remote();
    remote.reserve_shell_id("1");
    remote.reserve_shell_id("2");
    let never = AtomicBool::new(false);
    let result = remote
        .run(
            &call("shell", json!({"action":"run","command":"true"})),
            &never,
            Returns::Text,
        )
        .unwrap()
        .0;
    let id = result.facts.unwrap().shell.unwrap().id;
    assert!(id != "1" && id != "2", "{id}");
}

#[test]
fn a_socket_worker_keeps_shells_across_connections() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("worker.sock");
    let workspace = dir.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    {
        let socket = socket.clone();
        std::thread::spawn(move || {
            serve_socket(ToolSet::new(workspace, BTreeMap::new()), &socket).unwrap();
        });
    }
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let connect = {
        let socket = socket.clone();
        move || -> std::io::Result<Link> {
            let stream = std::os::unix::net::UnixStream::connect(&socket)?;
            Ok(Link {
                reader: Box::new(BufReader::new(stream.try_clone()?)),
                writer: Box::new(stream),
                guard: Box::new(()),
            })
        }
    };
    let never = AtomicBool::new(false);
    let first = Remote::new(connect.clone());
    let started = first
        .run(
            &call(
                "shell",
                json!({"action":"run","command":"sleep 2; echo survived","yield_ms":0}),
            ),
            &never,
            Returns::Text,
        )
        .unwrap()
        .0;
    let id = started.facts.unwrap().shell.unwrap().id;
    // the session goes away and comes back, as after a server restart.
    first.close();
    drop(first);
    let second = Remote::new(connect);
    let polled = second
        .run(
            &call("shell", json!({"action":"poll","id":id,"yield_ms":5000})),
            &never,
            Returns::Text,
        )
        .unwrap()
        .0;
    assert!(polled.text.contains("survived"), "{}", polled.text);
}

#[test]
fn structured_calls_bring_back_the_data_code_mode_reads() {
    let (dir, remote, _) = remote();
    std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
    let local = tempfile::tempdir().unwrap();
    let tools = ToolSet::new(local.path().to_path_buf(), BTreeMap::new()).with_runner(remote);
    let (result, data) = tools.execute_structured(
        &call("read_file", json!({"path":"a.txt"})),
        &AtomicBool::new(false),
    );
    assert!(!result.failed, "{}", result.text);
    let codemode::Data::Value(value) = data else {
        panic!("structured data")
    };
    assert!(value.to_string().contains("two"), "{value}");
}

#[test]
fn the_relay_forwards_each_reply_while_its_input_stays_open() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("worker.sock");
    std::fs::write(dir.path().join("a"), "a\n").unwrap();
    {
        let (socket, directory) = (socket.clone(), dir.path().to_path_buf());
        std::thread::spawn(move || {
            serve_socket(ToolSet::new(directory, BTreeMap::new()), &socket).unwrap();
        });
    }
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let (input, mut requests) = std::io::pipe().unwrap();
    let (replies, output) = std::io::pipe().unwrap();
    std::thread::spawn(move || relay_with(&socket, input, output));
    writeln!(
        requests,
        r#"{{"type":"call","id":1,"call":{{"name":"read_file","arguments":{{"path":"a"}}}}}}"#
    )
    .unwrap();
    // the reply must come while the request stream is still open.
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        BufReader::new(replies).read_line(&mut line).unwrap();
        sender.send(line).unwrap();
    });
    let line = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(line.contains(r#""id":1"#), "{line}");
    drop(requests);
}

#[test]
fn stopping_a_socket_worker_ends_its_shells() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("worker.sock");
    {
        let (socket, directory) = (socket.clone(), dir.path().to_path_buf());
        std::thread::spawn(move || {
            serve_socket(ToolSet::new(directory, BTreeMap::new()), &socket).unwrap();
        });
    }
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let connect = {
        let socket = socket.clone();
        move || -> std::io::Result<Link> {
            let stream = std::os::unix::net::UnixStream::connect(&socket)?;
            Ok(Link {
                reader: Box::new(BufReader::new(stream.try_clone()?)),
                writer: Box::new(stream),
                guard: Box::new(()),
            })
        }
    };
    let remote = Remote::new(connect);
    let never = AtomicBool::new(false);
    remote
        .run(
            &call(
                "shell",
                json!({"action":"run","command":"sleep 60","yield_ms":0}),
            ),
            &never,
            Returns::Text,
        )
        .unwrap();
    assert!(remote.shells().iter().any(|shell| shell.running));
    stop(&socket).unwrap();
    let listed = remote
        .run(
            &call("shell", json!({"action":"list"})),
            &never,
            Returns::Text,
        )
        .unwrap()
        .0;
    assert!(!listed.text.contains("\"running\":true"), "{}", listed.text);
}

#[test]
fn facts_outside_the_root_or_about_the_session_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    let directory = workspace.clone();
    let remote = Remote::new(move || link(directory.clone(), &Arc::new(AtomicUsize::new(0))))
        .mapped(&workspace, &workspace);
    let never = AtomicBool::new(false);
    let inside = remote
        .run(
            &call("write_file", json!({"path":"a.txt","content":"x"})),
            &never,
            Returns::Text,
        )
        .unwrap()
        .0;
    assert!(inside.facts.unwrap().edit.is_some());
    let elsewhere = dir.path().join("b.txt");
    let outside = remote
        .run(
            &call("write_file", json!({"path":elsewhere,"content":"x"})),
            &never,
            Returns::Text,
        )
        .unwrap()
        .0;
    assert!(outside.facts.is_none_or(|facts| facts.edit.is_none()));
    assert!(!inside_path(&workspace, &workspace.join("../b.txt")));
}

#[test]
fn mapped_facts_name_server_paths_and_others_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let instance = dir.path().join("instance").join("work");
    let server = dir.path().join("server").join("data");
    std::fs::create_dir_all(&instance).unwrap();
    let directory = instance.clone();
    let remote = Remote::new(move || link(directory.clone(), &Arc::new(AtomicUsize::new(0))))
        .mapped(&instance, &server);
    let never = AtomicBool::new(false);
    let run = |name: &str, arguments: serde_json::Value| {
        remote.run(&call(name, arguments), &never, Returns::Text)
    };
    let wrote = run("write_file", json!({"path":"src/a.txt","content":"x\n"}))
        .unwrap()
        .0
        .facts
        .unwrap();
    let expected = server.join("src/a.txt").display().to_string();
    assert_eq!(wrote.edit.unwrap().path, expected);
    assert_eq!(wrote.diff.unwrap().path, expected);
    // the worker wrote in its own workspace, not the server's.
    assert!(instance.join("src/a.txt").is_file());
    assert!(!server.exists());
    let read = run("read_file", json!({"path":instance.join("src/a.txt")}))
        .unwrap()
        .0
        .facts
        .unwrap();
    assert_eq!(read.read.unwrap().path, expected);

    // outside the instance's workspace, or escaping it, nothing is said.
    let elsewhere = dir.path().join("b.txt");
    let escaping = format!("{}/../b.txt", instance.display());
    for path in [
        elsewhere.display().to_string(),
        "../b.txt".into(),
        escaping,
        server.join("c.txt").display().to_string(),
    ] {
        let facts = run("write_file", json!({"path":path,"content":"x"}))
            .unwrap()
            .0
            .facts;
        assert!(
            facts.is_none_or(|facts| facts.edit.is_none() && facts.diff.is_none()),
            "{path}"
        );
    }

    assert_eq!(
        map_path(&instance, &server, &instance),
        Some(server.display().to_string())
    );
    assert_eq!(
        map_path(&instance, &server, &instance.join("x/./y")),
        Some(server.join("x/y").display().to_string())
    );
    assert_eq!(
        map_path(
            &instance,
            &server,
            std::path::Path::new(&format!("{}//y", instance.display()))
        ),
        Some(server.join("y").display().to_string())
    );
    for path in [
        instance.join("../work/x"),
        instance.join("x/../../y"),
        dir.path().join("instance/workspace/x"),
        "work/x".into(),
    ] {
        assert_eq!(
            map_path(&instance, &server, &path),
            None,
            "{}",
            path.display()
        );
    }
    // the same root on both sides keeps the path as written.
    let same = instance.join("./x");
    assert_eq!(
        map_path(&instance, &instance, &same),
        Some(same.display().to_string())
    );
}

#[test]
fn test_facts_name_workspace_files_by_their_server_paths() {
    let instance = std::path::Path::new("/home/dev/.ev/s1/work");
    let server = std::path::Path::new("/state/volumes/live/v/data");
    let case = |location: &str| ev_protocol::TestCase {
        name: "t".into(),
        status: ev_protocol::TEST_FAIL.into(),
        location: location.into(),
        ..Default::default()
    };
    let file = |file: &str, cases| ev_protocol::TestFile {
        file: file.into(),
        tests: 1,
        cases,
    };
    let facts = Facts {
        tests: Some(ev_protocol::TestFacts {
            runner: "go".into(),
            files: vec![
                file(
                    "/home/dev/.ev/s1/work/pkg/a_test.go",
                    vec![case("/home/dev/.ev/s1/work/pkg/a_test.go:12")],
                ),
                // relative names, packages, and other paths stay as they are.
                file(
                    "example.com/m/pkg",
                    vec![case("src/lib.rs:3:5"), case("/usr/lib/x.py:1")],
                ),
                file("/home/dev/.ev/s1/work/../x_test.go", vec![case("")]),
            ],
            ..Default::default()
        }),
        ..Default::default()
    };
    let remote = Remote::new(|| Err(std::io::Error::other("unused"))).mapped(instance, server);
    let files = remote
        .sanitize(Some(Box::new(facts.clone())))
        .unwrap()
        .tests
        .unwrap()
        .files;
    assert_eq!(files[0].file, "/state/volumes/live/v/data/pkg/a_test.go");
    assert_eq!(
        files[0].cases[0].location,
        "/state/volumes/live/v/data/pkg/a_test.go:12"
    );
    assert_eq!(files[1..], facts.tests.as_ref().unwrap().files[1..]);
    // the same directory on both sides changes nothing.
    let same = Remote::new(|| Err(std::io::Error::other("unused"))).mapped(instance, instance);
    assert_eq!(same.sanitize(Some(Box::new(facts.clone()))), Some(facts));
}

fn inside_path(root: &std::path::Path, path: &std::path::Path) -> bool {
    inside(root, path)
}

#[test]
fn warming_connects_ahead_only_when_it_can_and_calls_reuse_it() {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path().to_path_buf();
    let (connects, warms) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let ready = Arc::new(AtomicBool::new(false));
    let remote = {
        let (directory, connects) = (directory.clone(), connects.clone());
        let (warm_directory, warms, ready) = (directory.clone(), warms.clone(), ready.clone());
        Remote::new(move || link(directory.clone(), &connects)).with_warm(move || {
            // like a pod that is gone: warming makes no connection.
            if !ready.load(Ordering::Relaxed) {
                return Ok(None);
            }
            link(warm_directory.clone(), &warms).map(Some)
        })
    };
    remote.warm();
    assert_eq!(warms.load(Ordering::Relaxed), 0);
    ready.store(true, Ordering::Relaxed);
    remote.warm();
    remote.warm();
    assert_eq!(warms.load(Ordering::Relaxed), 1);
    let tools = ToolSet::new(directory, BTreeMap::new()).with_runner(Arc::new(remote));
    let read = tools.execute(
        &call("glob_files", json!({"pattern":"*"})),
        &AtomicBool::new(false),
    );
    assert!(!read.failed, "{}", read.text);
    assert_eq!(connects.load(Ordering::Relaxed), 0);
}

#[test]
fn a_worker_keeps_a_finished_commands_result_over_its_encoded_size() {
    let (_dir, remote, _) = remote();
    let local = tempfile::tempdir().unwrap();
    let tools = ToolSet::new(local.path().to_path_buf(), BTreeMap::new()).with_runner(remote);
    // the shell's whole buffer at its worst escaping still fits a reply frame.
    let command = r"head -c 1048576 /dev/zero | tr '\0' '\001'; exit 3";
    let (result, data) = tools.execute_structured(
        &call("shell", json!({"command":command})),
        &AtomicBool::new(false),
    );
    assert!(!result.failed, "{:.200}", result.text);
    let codemode::Data::Json(text) = data else {
        panic!("not an observation")
    };
    let observation: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(observation["exit_code"], 3);
    assert_eq!(observation["output"].as_str().unwrap().len(), 1 << 20);
}

/// Answers as a worker from before steps failed: it waits, then reports the
/// command as running, without failing the call.
struct OlderWorker;

impl Runner for OlderWorker {
    fn run(
        &self,
        _: &ToolCall,
        _: &AtomicBool,
        _: Returns,
    ) -> Result<(ToolResult, codemode::Data)> {
        let observation = json!({"id":"sh1","running":true,"exit_code":null,"output":"partial"});
        Ok((
            ToolResult {
                text: observation.to_string(),
                facts: Some(Facts {
                    shell: Some(ev_protocol::ShellFacts {
                        id: "sh1".into(),
                        background: true,
                        duration_ms: 10000,
                        ..ev_protocol::ShellFacts::default()
                    }),
                    ..Facts::default()
                }),
                ..ToolResult::default()
            },
            codemode::Data::FromText,
        ))
    }
    fn shells(&self) -> Vec<shell::Info> {
        Vec::new()
    }
    fn reserve_shell_id(&self, _: &str) {}
    fn close(&self) {}
}

#[test]
fn an_older_workers_running_step_stops_the_program() {
    let local = tempfile::tempdir().unwrap();
    let tools = ToolSet::new(local.path().to_path_buf(), BTreeMap::new())
        .with_runner(Arc::new(OlderWorker));
    let off = AtomicBool::new(false);
    for (tool, arguments) in [
        ("shell", json!({"command":"sleep 60"})),
        ("shell", json!({"action":"run","command":"sleep 60"})),
        (
            "experiment",
            json!({"hypothesis":"h","expected":"e","command":"sleep 60"}),
        ),
    ] {
        let (result, data) = tools.execute_structured(&call(tool, arguments), &off);
        assert!(result.failed, "{tool}: {}", result.text);
        assert!(
            result.text.contains("sh1 is still running"),
            "{}",
            result.text
        );
        // the older worker consumed this output, so a poll cannot show it.
        assert!(result.text.contains("partial"), "{}", result.text);
        assert_eq!(result.facts.unwrap().shell.unwrap().id, "sh1");
        assert!(matches!(data, codemode::Data::FromText));
    }
    // a poll of a running command only observes it.
    let poll = call("shell", json!({"action":"poll","id":"sh1"}));
    let (result, _) = tools.execute_structured(&poll, &off);
    assert!(!result.failed, "{}", result.text);
    // a direct call leaves the decision to the model.
    let run = call("shell", json!({"command":"sleep 60"}));
    assert!(!tools.execute(&run, &off).failed);
}
