use super::*;
use ev_protocol::Event;

fn events() -> Vec<Event> {
    include_str!("../../../ev-protocol/tests/fixtures/timeline-study.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn fixture() -> Transcript {
    Transcript::from_events(&events())
}

fn built(t: &Transcript, graph: bool, range: Option<Range>) -> Model {
    build_selected(
        t,
        &Children::new(),
        events().last().unwrap().time,
        &mut Memo::default(),
        graph,
        None,
        range,
    )
}

#[test]
fn compressed_axis_round_trips_real_timestamps_including_idle() {
    let mut t = fixture();
    // process coverage is activity, not an idle gap.
    t.shells = ev_protocol::Shells::default();
    let chart = built(&t, false, None).chart;
    let (start, end) = chart.range();
    for at in (start..=end).step_by(137) {
        assert!(
            (chart.time_at(chart.at_time(at)) - at).abs() <= 1,
            "round trip at {at}"
        );
    }
    assert_eq!(chart.time_at(-10.), start);
    assert_eq!(chart.time_at(chart.length + 10.), end);
    assert!(chart.length < f64::from(i32::try_from(end - start).unwrap()) / 2.);
}

#[test]
fn slices_clip_calls_before_aggregation_and_do_not_prorate_tokens() {
    let t = fixture();
    let start = t.turns().next().unwrap().start.timestamp_millis();
    for (from, to, expected) in [
        (0, 10_000, 10_000),
        (8_100, 11_100, 3_000),
        (28_000, 36_000, 12_000),
        (100_000, 120_000, 0),
    ] {
        let model = built(&t, true, Some((start + from, start + to)));
        assert_eq!(model.graph.ms, expected, "slice {from}..{to}");
        assert!(!model.summary.contains("tokens"));
        assert!(
            !model.chart.spans.is_empty(),
            "graph keeps full overview geometry"
        );
    }
    let parallel = built(&t, true, Some((start + 28_000, start + 36_000)));
    assert_eq!(parallel.graph.inclusive_ms, 8_000);
    assert_eq!(built(&t, true, None).graph.inclusive_ms, 73_000);
    assert!(
        parallel.summary.starts_with("Slice busy 8.0s"),
        "{}",
        parallel.summary
    );
}

#[test]
fn later_turn_poll_refreshes_observed_coverage_without_relaying_finished_turns() {
    let all = events();
    let split = all.iter().position(|e| e.kind == "turn.end").unwrap() + 1;
    let mut t = Transcript::from_events(&all[..split]);
    let mut memo = Memo::default();
    let before = build_selected(
        &t,
        &Children::new(),
        all[split - 1].time,
        &mut memo,
        false,
        None,
        None,
    );
    let process = before
        .chart
        .spans
        .iter()
        .find(|s| s.kind == Kind::Process)
        .unwrap();
    let id = process.id;
    assert_eq!(
        process.start, process.end,
        "one observation does not prove a lifetime"
    );
    assert!(matches!(&process.detail,Detail::Text(t) if t.contains("running when last observed")));
    let laid = memo.turns.get(&0).unwrap().1.clone();
    memo.recycle(Rc::new(before));
    for event in &all[split..] {
        t.push(event);
    }
    let after = build_selected(
        &t,
        &Children::new(),
        all.last().unwrap().time,
        &mut memo,
        false,
        None,
        None,
    );
    assert!(Rc::ptr_eq(&laid, &memo.turns.get(&0).unwrap().1));
    let process = after.chart.spans.iter().find(|s| s.id == id).unwrap();
    assert!(process.end > process.start);
    assert!(
        matches!(&process.detail,Detail::Text(t) if t.contains("completion observed · exit 101"))
    );
    let marker = after.chart.markers.iter().find(|m| m.failed).unwrap();
    assert!(marker.detail.contains("12 tests: 11 passed, 1 failed"));
    let at = marker.target.unwrap();
    let Entry::Turn(turn) = &t.entries[at.0] else {
        panic!("observation turn")
    };
    let Item::Tool(tool) = &turn.items[at.1] else {
        panic!("observation tool")
    };
    assert_eq!(
        marker.at,
        after
            .chart
            .at_time(tool.result.as_ref().unwrap().time.timestamp_millis())
    );
}

#[test]
fn model_phases_only_use_recorded_first_output_and_have_no_nested_phases() {
    let t = fixture();
    let model = built(&t, false, None);
    let phases: Vec<_> = model
        .chart
        .spans
        .iter()
        .filter(|s| s.kind == Kind::Phase)
        .collect();
    assert_eq!(phases.len(), 14);
    let mut old = t.clone();
    for entry in &mut old.entries {
        if let Entry::Turn(turn) = entry {
            for response in &mut turn.calls {
                response.call = None;
            }
        }
    }
    assert!(
        !built(&old, false, None)
            .chart
            .spans
            .iter()
            .any(|s| s.kind == Kind::Phase)
    );
}

#[test]
fn nested_calls_and_waits_keep_ownership_in_followed_children() {
    let mut values: Vec<serde_json::Value> =
        include_str!("../../../ev-protocol/tests/fixtures/timeline-study.jsonl")
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
    let result = values
        .iter_mut()
        .find(|e| e["codemode_result"]["call"] == "read")
        .unwrap();
    result["codemode_result"]["run"] =
        serde_json::json!({"start":"2026-11-02T10:00:10Z","duration_ms":1100});
    let pos = values
        .iter()
        .position(|e| e["codemode_result"]["call"] == "read")
        .unwrap();
    values.splice(pos..pos,[
        serde_json::json!({"time":"2026-11-02T10:00:08.200Z","type":"approval","approval":{"id":"a","call_id":"read","tool":"read_file","effect":"read synthetic file"}}),
        serde_json::json!({"time":"2026-11-02T10:00:09Z","type":"decision","decision":{"approval":"a","approved":true}}),
    ]);
    let events: Vec<Event> = values
        .into_iter()
        .enumerate()
        .map(|(i, mut v)| {
            v["seq"] = (i + 1).into();
            serde_json::from_value(v).unwrap()
        })
        .collect();
    let t = Transcript::from_events(&events);
    let start = t.turns().next().unwrap().start.timestamp_millis();
    let sliced = built(&t, true, Some((start + 8_200, start + 9_000)));
    assert!(
        sliced.summary.contains("waiting on approval 0.8s"),
        "{}",
        sliced.summary
    );
    for owner in [None, Some((9, 4))] {
        let turn = t.turns().next().unwrap();
        let node = turn_node(
            &t,
            turn,
            (0, 1),
            &turn.steps(events.last().unwrap().time),
            None,
            owner,
            events.last().unwrap().time,
        );
        let program = node
            .children
            .iter()
            .find(|n| n.label.starts_with("codemode "))
            .unwrap();
        assert!(program.children.iter().any(|n| n.kind == Kind::Approval));
        assert!(program.children.iter().any(|n| n.kind == Kind::Queued));
        assert!(
            program
                .children
                .iter()
                .any(|n| n.label.starts_with("read_file "))
        );
        assert!(!node.children.iter().any(|n| n.kind == Kind::Approval));
        assert!(program.children.iter().all(|n| n.id.owner == owner));
        assert!(
            program
                .children
                .windows(2)
                .all(|pair| pair[0].start <= pair[1].start)
        );
    }
}

#[test]
fn parallel_descendant_self_time_uses_union_and_keeps_inclusive_duration() {
    let t = fixture();
    let turn = t.turns().next().unwrap();
    let mut node = turn_node(
        &t,
        turn,
        (0, 1),
        &turn.steps(events().last().unwrap().time),
        None,
        None,
        events().last().unwrap().time,
    );
    let parent = node
        .children
        .iter_mut()
        .find(|n| n.label.starts_with("codemode "))
        .unwrap();
    let child = parent.children[0].clone();
    parent.children = vec![child.clone(), child];
    let mut root = Frame::new("root", Kind::Session);
    add_nodes(
        &mut root,
        std::slice::from_ref(parent),
        None,
        &t,
        &Children::new(),
    );
    root.settle();
    let frame = &root.children[0].children[0];
    assert_eq!(frame.inclusive_ms, 12_000);
    assert_eq!(
        frame.ms, 15_000,
        "two parallel 3s calls plus 9s self coverage"
    );
    assert_eq!(
        frame
            .children
            .iter()
            .find(|c| c.label == "self / waiting")
            .unwrap()
            .ms,
        9_000
    );
}

#[test]
fn followed_turn_gaps_are_explicit_self_time_not_blank_width() {
    let t = fixture();
    let turn = t.turns().next().unwrap();
    let mut node = turn_node(
        &t,
        turn,
        (0, 1),
        &turn.steps(events().last().unwrap().time),
        None,
        None,
        events().last().unwrap().time,
    );
    let mut parent = node.children.remove(1);
    assert!(parent.label.starts_with("codemode"));
    let first = parent.children[0].clone();
    let mut second = first.clone();
    second.start += chrono::Duration::seconds(6);
    second.end += chrono::Duration::seconds(6);
    let mut child_turn = parent.clone();
    child_turn.kind = Kind::Turn;
    child_turn.children = vec![first, second];
    parent.kind = Kind::Subagent;
    parent.children = vec![child_turn];
    let mut root = Frame::new("root", Kind::Session);
    add_nodes(&mut root, &[parent], None, &t, &Children::new());
    root.settle();
    let frame = &root.children[0].children[0];
    assert_eq!(frame.ms, 12_000);
    assert_eq!(
        frame
            .children
            .iter()
            .find(|c| c.label == "self / waiting")
            .map(|c| c.ms),
        Some(6_000)
    );
}

#[test]
fn chart_and_graph_use_historical_model_names_without_effort_suffixes() {
    let mut t = fixture();
    t.state.session.settings.model = "different-next-model".into();
    t.state.session.settings.effort = "high".into();
    let model = built(&t, true, None);
    assert!(
        model
            .chart
            .spans
            .iter()
            .filter(|s| s.kind == Kind::Model)
            .all(|s| &*s.label == "gpt-6.1-sol")
    );
    for turn in &model.graph.children {
        let calls = turn
            .children
            .iter()
            .filter(|f| f.kind == Kind::Model)
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 1);
        assert!(calls.iter().all(|f| f.label == "gpt-6.1-sol"));
    }
}

#[test]
fn measured_exit_precedes_late_poll_and_extends_turn_axis() {
    let mut t = fixture();
    let background = t.shells.observed_backgrounds().next().unwrap();
    let origin = background.origin;
    let id = background.id.clone();
    let Entry::Turn(turn) = &t.entries[origin.0] else {
        panic!()
    };
    let Item::Tool(tool) = &turn.items[origin.1] else {
        panic!()
    };
    let started = tool.time;
    t.state.shell_processes.insert(
        id.clone(),
        ev_protocol::ShellLifetime {
            id,
            call_id: tool.call.id.clone(),
            command: "synthetic process".into(),
            cwd: "/".into(),
            pid: 1,
            started,
            stop_requests: vec![],
            end: Some(ev_protocol::ShellEnd::Exited {
                time: started + chrono::Duration::hours(2),
                duration_ms: 180_000,
                exit_code: 7,
            }),
        },
    );
    let model = built(&t, false, None);
    let (i, process) = model
        .chart
        .spans
        .iter()
        .enumerate()
        .find(|(_, s)| s.kind == Kind::Process)
        .unwrap();
    assert_eq!(
        model.chart.interval(i),
        (ms(started), ms(started) + 180_000)
    );
    assert!(model.chart.range().1 >= ms(started) + 180_000);
    assert!(matches!(&process.detail, Detail::Text(text) if text.contains("exit 7")));
    let process = t.state.shell_processes.values_mut().next().unwrap();
    let Some(ev_protocol::ShellEnd::Exited { duration_ms, .. }) = &mut process.end else {
        panic!()
    };
    *duration_ms = 600_000;
    let late = built(&t, false, None);
    assert!(
        late.chart.range().1 >= ms(started) + 600_000,
        "exit beyond last turn must not clamp"
    );
    assert_eq!(model.summary, late.summary, "processes never add busy time");
}

fn lifecycle_only(t: &mut Transcript, id: &str, start: i64, duration: Option<u64>) {
    let started = time(start);
    t.state.shell_processes.insert(
        id.into(),
        ev_protocol::ShellLifetime {
            id: id.into(),
            call_id: format!("unresolved-{id}"),
            command: "synthetic".into(),
            cwd: "/".into(),
            pid: 1,
            started,
            stop_requests: vec![],
            end: duration.map(|duration_ms| ev_protocol::ShellEnd::Exited {
                time: started + chrono::Duration::seconds(300),
                duration_ms,
                exit_code: 9,
            }),
        },
    );
}

#[test]
fn no_poll_lifecycle_axis_packing_and_scoped_relationships() {
    let mut parent = Transcript::default();
    let mut child = Transcript::default();
    let base = ms(events()[0].time);
    lifecycle_only(&mut child, "sh1", base, Some(1000));
    lifecycle_only(&mut parent, "sh1", base + 1000, Some(1000));
    lifecycle_only(&mut parent, "sh2", base + 1500, Some(500));
    let children = Children::from([((0, 0), &child)]);
    let model = build(&parent, &children, time(base));
    assert_eq!(model.chart.range(), (base, base + 2000));
    assert_eq!(model.chart.process_heading, Some(0));
    assert_eq!(model.chart.rows[0], Vec::<usize>::new());
    let spans = &model.chart.spans;
    assert_eq!(spans[0].id.owner, Some((0, 0)));
    assert_eq!(spans[0].row, spans[1].row, "equal boundary reuses lane");
    assert_ne!(spans[1].row, spans[2].row, "overlap needs lane");
    for row in &model.chart.rows {
        for pair in row.windows(2) {
            assert!(spans[pair[0]].end <= spans[pair[1]].start);
        }
    }
    let marker = model
        .chart
        .markers
        .iter()
        .find(|m| m.id.owner == Some((0, 0)))
        .unwrap();
    assert!(model.chart.related(spans[0].id, marker.id));
    assert!(!model.chart.related(spans[1].id, marker.id));
    assert_eq!(model.graph.ms, 0);
}

#[test]
fn lost_and_offline_are_unknown_and_stop_after_exit_is_not_intentional() {
    let mut t = Transcript::default();
    let base = ms(events()[0].time);
    lifecycle_only(&mut t, "sh1", base, None);
    lifecycle_only(&mut t, "sh2", base + 1000, None);
    t.state.shell_processes.get_mut("sh2").unwrap().end =
        Some(ev_protocol::ShellEnd::TrackingLost {
            time: time(base + 5000),
            reason: "restart".into(),
        });
    lifecycle_only(&mut t, "sh3", base + 2000, Some(200));
    t.state
        .shell_processes
        .get_mut("sh3")
        .unwrap()
        .stop_requests
        .push(ev_protocol::ShellStopRequest {
            time: time(base + 400_000),
            force: false,
        });
    let model = built(&t, false, None);
    for (i, s) in model
        .chart
        .spans
        .iter()
        .enumerate()
        .filter(|(_, s)| s.label.starts_with("sh1") || s.label.starts_with("sh2"))
    {
        assert_eq!(model.chart.interval(i).0, model.chart.interval(i).1);
        assert!(matches!(&s.detail, Detail::Text(text) if text.contains("unknown")));
    }
    assert!(
        model
            .chart
            .markers
            .iter()
            .any(|m| m.id.kind == Kind::ProcessLost && m.id.start == base + 5000)
    );
    assert!(
        model
            .chart
            .markers
            .iter()
            .any(|m| m.id.kind == Kind::ProcessExit && m.failed)
    );
    t.state
        .shell_processes
        .get_mut("sh3")
        .unwrap()
        .stop_requests[0]
        .time = time(base + 2100);
    let model = built(&t, false, None);
    assert!(
        !model
            .chart
            .markers
            .iter()
            .any(|m| m.id.kind == Kind::ProcessExit && m.failed)
    );
}

#[test]
fn before_result_lifecycle_is_visible_but_foreground_completion_is_not_duplicated() {
    let mut all = events();
    for event in &mut all {
        if let Some(message) = &mut event.message
            && message.tool_call_id == "verify-build"
        {
            message.text =
                serde_json::json!({"id":"sh99","running":false,"exit_code":0,"output":"done"})
                    .to_string();
            message.facts = None;
        }
    }
    let mut t = Transcript::from_events(&all);
    t.state.shell_processes.clear();
    let (at, call_id, started) = t
        .entries
        .iter()
        .enumerate()
        .find_map(|(e, entry)| {
            let Entry::Turn(turn) = entry else {
                return None;
            };
            turn.items.iter().enumerate().find_map(|(i, item)| {
                let Item::Tool(tool) = item else {
                    return None;
                };
                (tool.call.id == "verify-build").then(|| ((e, i), tool.call.id.clone(), tool.time))
            })
        })
        .unwrap();
    lifecycle_only(&mut t, "sh99", ms(started), Some(100));
    t.state.shell_processes.get_mut("sh99").unwrap().call_id = call_id;
    assert!(
        !built(&t, false, None)
            .chart
            .spans
            .iter()
            .any(|s| s.label.starts_with("sh99"))
    );
    let life = t.state.shell_processes["sh99"].clone();
    let before_result = all
        .iter()
        .position(|event| {
            event
                .message
                .as_ref()
                .is_some_and(|m| m.tool_call_id == "verify-build")
        })
        .unwrap();
    let mut t = Transcript::from_events(&all[..before_result]);
    t.state.shell_processes.insert("sh99".into(), life);
    let chart = built(&t, false, None).chart;
    let process = chart
        .spans
        .iter()
        .find(|s| s.label.starts_with("sh99"))
        .unwrap();
    assert_eq!(process.target, Some(at));
    assert!(
        chart.spans.iter().any(|s| s.kind == Kind::Tool
            && s.target == Some(at)
            && chart.related(process.id, s.id))
    );
}

#[test]
fn tracking_loss_does_not_turn_later_polls_into_restart_coverage() {
    let mut t = fixture();
    let background = t.shells.observed_backgrounds().next().unwrap();
    let origin = background.origin;
    let id = background.id.clone();
    let Entry::Turn(turn) = &t.entries[origin.0] else {
        panic!()
    };
    let Item::Tool(tool) = &turn.items[origin.1] else {
        panic!()
    };
    let (started, call_id) = (tool.time, tool.call.id.clone());
    lifecycle_only(&mut t, &id, ms(started), None);
    let life = t.state.shell_processes.get_mut(&id).unwrap();
    life.call_id = call_id;
    life.end = Some(ev_protocol::ShellEnd::TrackingLost {
        time: started + chrono::Duration::milliseconds(1),
        reason: "restart".into(),
    });
    let chart = built(&t, false, None).chart;
    let (index, _) = chart
        .spans
        .iter()
        .enumerate()
        .find(|(_, s)| s.kind == Kind::Process)
        .unwrap();
    assert_eq!(chart.interval(index), (ms(started), ms(started)));
}

#[test]
fn simultaneous_unresolved_processes_have_distinct_selection_identity() {
    let mut t = Transcript::default();
    let base = ms(events()[0].time);
    lifecycle_only(&mut t, "sh1", base, Some(1000));
    lifecycle_only(&mut t, "sh2", base, Some(1000));
    let chart = built(&t, false, None).chart;
    assert_ne!(chart.spans[0].id, chart.spans[1].id);
    let marker = chart
        .markers
        .iter()
        .find(|m| m.id.process == Some(1))
        .unwrap();
    assert!(chart.related(chart.spans[0].id, marker.id));
    assert!(!chart.related(chart.spans[1].id, marker.id));
}

#[test]
fn reused_call_ids_keep_handle_proven_origins_and_ambiguous_lifetimes() {
    let mut t = fixture();
    let background = t.shells.observed_backgrounds().next().unwrap();
    let (origin, id) = (background.origin, background.id.clone());
    let Entry::Turn(turn) = &t.entries[origin.0] else {
        panic!()
    };
    let Item::Tool(call) = &turn.items[origin.1] else {
        panic!()
    };
    let (call_id, started) = (call.call.id.clone(), call.time);
    lifecycle_only(&mut t, &id, ms(started), Some(100));
    t.state.shell_processes.get_mut(&id).unwrap().call_id = call_id.clone();
    let later = t
        .entries
        .iter_mut()
        .enumerate()
        .skip(origin.0 + 1)
        .find_map(|(_, e)| {
            let Entry::Turn(turn) = e else { return None };
            turn.items.iter_mut().find_map(|item| match item {
                Item::Tool(tool) => Some(tool),
                _ => None,
            })
        })
        .expect("fixture has a later tool call");
    later.call.id = call_id;
    let chart = built(&t, false, None).chart;
    let process = chart
        .spans
        .iter()
        .find(|s| s.kind == Kind::Process && s.label.starts_with(&id))
        .unwrap();
    assert_eq!(
        process.target,
        Some(origin),
        "the returned handle proves the original call"
    );

    let mut ambiguous = Transcript::default();
    let values = [
        serde_json::json!({"type":"session","session":{"id":"test"}}),
        serde_json::json!({"type":"turn.start","turn_start":{"id":"first"}}),
        serde_json::json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"same","name":"shell","arguments":{"command":"sleep 1"}}]}}),
        serde_json::json!({"type":"message","message":{"role":"tool","tool_call_id":"same","text":"{}"}}),
        serde_json::json!({"type":"turn.end","turn_end":{"id":"first","status":"done"}}),
        serde_json::json!({"type":"turn.start","turn_start":{"id":"second"}}),
        serde_json::json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"same","name":"shell","arguments":{"command":"sleep 2"}}]}}),
        serde_json::json!({"type":"message","message":{"role":"tool","tool_call_id":"same","text":"{}"}}),
        serde_json::json!({"type":"turn.end","turn_end":{"id":"second","status":"done"}}),
    ];
    for (i, mut value) in (0_i64..).zip(values) {
        value["seq"] = serde_json::json!(i + 1);
        value["time"] = serde_json::json!(started + chrono::Duration::seconds(i));
        ambiguous.push(&serde_json::from_value(value).unwrap());
    }
    lifecycle_only(&mut ambiguous, "sh99", ms(started), Some(100));
    ambiguous
        .state
        .shell_processes
        .get_mut("sh99")
        .unwrap()
        .call_id = "same".into();
    let chart = built(&ambiguous, false, None).chart;
    let process = chart
        .spans
        .iter()
        .find(|s| s.kind == Kind::Process)
        .expect("ambiguity must not hide evidence");
    assert_eq!(process.target, None, "do not guess between reused call ids");
}

#[test]
fn stop_markers_in_one_millisecond_keep_distinct_identity() {
    let mut t = Transcript::default();
    let base = ms(events()[0].time);
    lifecycle_only(&mut t, "sh1", base, None);
    let life = t.state.shell_processes.get_mut("sh1").unwrap();
    for force in [false, true] {
        life.stop_requests.push(ev_protocol::ShellStopRequest {
            time: time(base + 10),
            force,
        });
    }
    let chart = built(&t, false, None).chart;
    let stops: Vec<_> = chart
        .markers
        .iter()
        .filter(|m| m.id.kind == Kind::ProcessStop)
        .collect();
    assert_eq!(stops.len(), 2);
    assert_ne!(stops[0].id, stops[1].id);
    assert!(!stops[0].detail.contains("force"));
    assert!(stops[1].detail.contains("force"));
    let identities: Vec<_> = stops.iter().map(|m| m.id).collect();
    t.state.shell_processes.get_mut("sh1").unwrap().end = Some(ev_protocol::ShellEnd::Exited {
        time: time(base + 20),
        duration_ms: 20,
        exit_code: -15,
    });
    let completed = built(&t, false, None).chart;
    let after: Vec<_> = completed
        .markers
        .iter()
        .filter(|m| m.id.kind == Kind::ProcessStop)
        .map(|m| m.id)
        .collect();
    assert_eq!(
        identities, after,
        "exit arrival must not renumber stop markers"
    );
}
