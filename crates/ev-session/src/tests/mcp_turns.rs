//! MCP servers across turns: a server a turn started serves the next
//! turn, and a turn's end never waits for a server to stop.
use super::prefix::mcp_server;
use super::*;

/// A [`Script`] that notes when each of its calls returns.
#[derive(Clone, Default)]
struct Clocked {
    script: Script,
    returned: Arc<Mutex<Vec<Instant>>>,
}
impl Provider for Clocked {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let response = self.script.complete(request, cancel, progress);
        lock(&self.returned).push(Instant::now());
        response
    }
}
impl RuntimeFactory for Clocked {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}

fn calls(name: &str, arguments: Value) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: format!("call-{}", new_id()),
            name: name.into(),
            arguments,
        }],
        ..Message::default()
    }
}
fn reply(text: &str) -> Message {
    Message {
        role: "assistant".into(),
        text: text.into(),
        ..Message::default()
    }
}

/// A session whose directory has the trusted `local` server of
/// [`mcp_server`], each start of which appends its pid to `starts`.
struct Scene {
    provider: Clocked,
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
    live: Subscription,
    turns: usize,
}
impl Scene {
    fn new() -> Self {
        let provider = Clocked::default();
        let (root, manager, session) = fixture_with(Arc::new(provider.clone()));
        mcp_server(&root);
        let script = root.join("mcp.sh");
        let body = fs::read_to_string(&script).unwrap();
        let starts = root.join("starts");
        fs::write(
            &script,
            format!("echo $$ >> '{}'\n{body}", starts.display()),
        )
        .unwrap();
        let live = session.subscribe(0).unwrap();
        Self {
            provider,
            root,
            manager,
            session,
            live,
            turns: 0,
        }
    }
    /// Run a turn to its end; returns the time from the provider's last
    /// reply to the arrival of `turn.end`.
    fn turn(&mut self, replies: Vec<Message>) -> Duration {
        for message in replies {
            self.provider.script.reply(message);
        }
        let mut submitted = input(&format!("turn {}", self.turns));
        submitted.mode = "queue".into();
        self.session.submit("client", submitted).unwrap();
        self.turns += 1;
        loop {
            let frame = self
                .live
                .receiver
                .recv_timeout(Duration::from_secs(10))
                .expect("turn.end");
            if text(&frame, "type") == "turn.end" {
                let ended = Instant::now();
                let last = *lock(&self.provider.returned).last().unwrap();
                done(&self.session);
                return ended - last;
            }
        }
    }
    /// The pids of the server's starts so far.
    fn starts(&self) -> Vec<i32> {
        fs::read_to_string(self.root.join("starts"))
            .unwrap_or_default()
            .lines()
            .map(|pid| pid.parse().unwrap())
            .collect()
    }
    /// The gap between the provider's reply that asked for the call and
    /// its next request: the call, and the records around it.
    fn call_gap(&self, turn_replies: usize) -> Duration {
        let returned = lock(&self.provider.returned);
        let at = returned.len() - turn_replies;
        returned[at + 1] - returned[at]
    }
    fn end(self) {
        drop(self.live);
        self.manager.shutdown().unwrap();
        fs::remove_dir_all(self.root).unwrap();
    }
}

/// Times the done-when of #761 step 4.1 with the stdio fixture server:
/// the provider's last reply to `turn.end`, and the first MCP call of a
/// second turn. Run with `--ignored --nocapture`.
#[test]
#[ignore = "measurement"]
fn mcp_turn_timings() {
    let rounds = 30;
    let mut first_end = Vec::new();
    let mut second_end = Vec::new();
    let mut first_call = Vec::new();
    let mut second_call = Vec::new();
    for _ in 0..rounds {
        let mut scene = Scene::new();
        let select = json!({"server":"local","tool":"zulu"});
        let call = || calls("mcp__local__zulu", json!({"q":"z"}));
        first_end.push(scene.turn(vec![calls("mcp_select_tool", select), call(), reply("one")]));
        first_call.push(scene.call_gap(2));
        second_end.push(scene.turn(vec![call(), reply("two")]));
        second_call.push(scene.call_gap(2));
        scene.end();
    }
    let report = |name: &str, samples: &mut Vec<Duration>| {
        samples.sort();
        let at = |q: usize| samples[(samples.len() - 1) * q / 100];
        println!(
            "{name:<34} p50 {:>9.3?} p90 {:>9.3?} max {:>9.3?}",
            at(50),
            at(90),
            at(100)
        );
    };
    println!("{rounds} sessions, two turns each");
    report("turn 1: last reply to turn.end", &mut first_end);
    report("turn 2: last reply to turn.end", &mut second_end);
    report("turn 1: first MCP call", &mut first_call);
    report("turn 2: first MCP call", &mut second_call);
}

fn alive(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}
/// Run a turn that selects and calls the server's `zulu`; returns the
/// pid of the server it started.
fn first_turn(scene: &mut Scene) -> i32 {
    scene.turn(vec![
        calls("mcp_select_tool", json!({"server":"local","tool":"zulu"})),
        calls("mcp__local__zulu", json!({"q":"z"})),
        reply("one"),
    ]);
    let starts = scene.starts();
    assert_eq!(starts.len(), 1, "{starts:?}");
    starts[0]
}

#[test]
fn a_server_outlives_its_turn_and_serves_the_next() {
    let mut scene = Scene::new();
    let pid = first_turn(&mut scene);
    // turn.end came with nothing stopped.
    assert!(alive(pid));
    scene.turn(vec![
        calls("mcp__local__zulu", json!({"q":"again"})),
        reply("two"),
    ]);
    assert_eq!(scene.starts(), [pid]);
    let found = scene.session.events().into_iter().filter(|e| {
        text(e, "type") == "message"
            && e["message"]["role"] == "tool"
            && e.to_string().contains("found")
    });
    assert_eq!(found.count(), 2);
    // shutdown stops it before it returns.
    scene.end();
    assert!(!alive(pid));
}

#[test]
fn unload_close_and_archive_stop_the_server() {
    // unload.
    let mut scene = Scene::new();
    let pid = first_turn(&mut scene);
    let Scene {
        manager,
        session,
        live,
        root,
        ..
    } = scene;
    drop((live, session));
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    assert!(!alive(pid), "unload");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    // close.
    let mut scene = Scene::new();
    let pid = first_turn(&mut scene);
    scene.session.close("client").unwrap();
    assert!(!alive(pid), "close");
    scene.end();
    // archive.
    let mut scene = Scene::new();
    let pid = first_turn(&mut scene);
    let id = scene.session.id();
    scene.manager.archive(&id, "client", true, false).unwrap();
    assert!(!alive(pid), "archive");
    scene.end();
}

#[test]
fn a_changed_definition_stops_the_old_server_for_the_new() {
    let mut scene = Scene::new();
    let pid = first_turn(&mut scene);
    let config = ev_mcp::Config {
        profile_dir: scene.root.join("home"),
        workspace: scene.root.clone(),
    };
    let mut server = config.list().unwrap().remove(0).server;
    server.env.insert("CHANGED".into(), "1".into());
    config.save("local", server).unwrap();
    scene.turn(vec![
        calls("mcp__local__zulu", json!({"q":"again"})),
        reply("two"),
    ]);
    let starts = scene.starts();
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(alive(starts[1]));
    // the old one stops off the turn's thread.
    wait(|| !alive(pid));
    scene.end();
}
