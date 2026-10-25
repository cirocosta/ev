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
    let t = fixture();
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
