use ev_protocol::{Event, ToolCall, ToolCallItem, Transcript};
use serde_json::json;

use super::*;
use crate::timeline::{Busy, TimelineLog, TurnSpans};

fn fixture() -> (Transcript, i64) {
    let events: Vec<Event> =
        include_str!("../../../../ev-protocol/tests/fixtures/timeline-study.jsonl")
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
    let now = events.last().unwrap().time.timestamp_millis();
    (Transcript::from_events(&events), now)
}

fn derived(t: &Transcript, now: i64) -> Arc<SessionTimeline> {
    let mut log = TimelineLog::default();
    log.watch(true);
    log.current(
        t,
        chrono::DateTime::from_timestamp_millis(now)
            .unwrap()
            .fixed_offset(),
    )
}

fn built(timeline: &SessionTimeline, range: Option<(i64, i64)>, as_of: i64) -> GraphFrame {
    aggregate(&SessionKey::new("m", "root"), timeline, &[], range, as_of)
}

fn child<'a>(frame: &'a GraphFrame, label: &str) -> &'a GraphFrame {
    frame
        .children
        .iter()
        .find(|c| &*c.key.label == label)
        .unwrap_or_else(|| panic!("missing {label} in {frame:?}"))
}

fn node(kind: Kind, label: &str, start: i64, end: i64, depth: u8) -> Node {
    Node {
        span: Span {
            start,
            end,
            open: false,
            kind,
            label: label.into(),
            target: None,
            nested: false,
        },
        depth,
        child: None,
        graph: GraphMeta::Span,
    }
}

#[test]
fn small_groups_keep_exact_command_identity_as_the_index_grows() {
    let command = |n: u64, target| {
        let mut frame = Builder::new(GraphKey {
            kind: Some(Kind::Shell),
            label: "shared preview".into(),
            identity: Some(format!("script {n}").into()),
        });
        frame.aggregate_ms = 1;
        frame.inclusive_ms = 1;
        frame.target = Some(RowId(target));
        frame
    };
    let mut parent = Builder::new(GraphKey {
        kind: None,
        label: "root".into(),
        identity: None,
    });
    let mut walk = Walk::new(None);
    for n in 0..6 {
        parent.merge(command(n, n), &mut walk).unwrap();
        parent.merge(command(0, 9), &mut walk).unwrap();
        parent.merge(command(n, n), &mut walk).unwrap();
        assert_eq!(parent.children.len(), usize::try_from(n).unwrap() + 1);
        assert_eq!(parent.children[0].target, None);
        if n < 4 {
            assert_eq!(parent.index.capacity(), 0);
        }
    }
    for n in 0..6 {
        parent.merge(command(n, n), &mut walk).unwrap();
    }
    let frame = parent.finish(&mut walk).unwrap();
    assert_eq!(frame.children.len(), 6);
    assert_eq!(frame.children[0].aggregate_ms, 9);
    assert_eq!(frame.children[0].target, None);
    for (n, child) in frame.children.iter().enumerate().skip(1) {
        assert_eq!(child.target, Some(RowId(u64::try_from(n).unwrap())));
        assert_eq!(child.aggregate_ms, 3);
    }
}

fn shell_history(commands: &[&str]) -> Arc<SessionTimeline> {
    let mut events = vec![
        (0, "session", json!({"id": "shell-identity", "cwd": "/w"})),
        (0, "turn.start", json!({"id": "turn"})),
        (
            0,
            "message",
            json!({"role": "user", "text": "run commands"}),
        ),
    ];
    for (index, command) in commands.iter().enumerate() {
        let id = format!("call-{index}");
        events.push((index * 2 + 1, "message", json!({"role": "assistant",
            "tool_calls": [{"id": id, "name": "shell", "arguments": {"action": "run", "command": command}}]})));
        events.push((
            index * 2 + 2,
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "done"}),
        ));
    }
    events.push((
        commands.len() * 2 + 1,
        "turn.end",
        json!({"id": "turn", "status": "done"}),
    ));
    let events: Vec<Event> = events.into_iter().enumerate().map(|(index, (second, kind, payload))| {
        let mut event = json!({"seq": index + 1, "time": format!("2026-11-01T00:00:{second:02}Z"), "type": kind});
        event[kind.replace('.', "_")] = payload;
        serde_json::from_value(event).unwrap()
    }).collect();
    let mut folder = crate::session::Folder::new("shell-identity".into());
    folder.watch_timeline(true);
    folder.apply(
        events
            .into_iter()
            .map(|event| crate::Signal::Event(Box::new(event))),
    );
    folder.snapshot(std::time::Duration::ZERO).timeline
}

// pinned tools.rs:637-641,657-660 keeps the transport in a shell hint;
// flame.rs::classify cuts its raw first-line preview to 80 characters.
#[test]
fn shell_hosts_stay_distinct_graph_operations_while_chart_keeps_its_preview() {
    let commands = ["ssh host-a 'cargo test'", "ssh host-b 'cargo test'"];
    let timeline = shell_history(&commands);
    let chart: Vec<_> = timeline
        .turns
        .iter()
        .flat_map(|t| t.nodes.iter())
        .filter(|n| n.span.kind == Kind::Shell)
        .map(|n| &*n.span.label)
        .collect();
    assert_eq!(chart, ["shell cargo test", "shell cargo test"]);
    let graph = built(&timeline, None, timeline.at);
    let operations = &child(&graph.children[0], "command").children;
    assert_eq!(
        operations.iter().map(|f| &*f.key.label).collect::<Vec<_>>(),
        commands
    );
    assert!(operations.iter().all(|f| f.aggregate_ms == 1_000));
}

#[test]
fn multiline_shell_graph_identity_is_the_trimmed_raw_first_line() {
    let timeline = shell_history(&[
        "  cargo test  \n cargo check \n",
        "  printf 'a\\nb'\n echo done ",
        "   ",
    ]);
    let chart: Vec<_> = timeline
        .turns
        .iter()
        .flat_map(|t| t.nodes.iter())
        .filter(|n| n.span.kind == Kind::Shell)
        .map(|n| &*n.span.label)
        .collect();
    assert_eq!(
        chart,
        [
            "shell cargo test; cargo check",
            "shell printf 'a\\nb'; echo done",
            "shell"
        ]
    );
    let graph = built(&timeline, None, timeline.at);
    let operations = &child(&graph.children[0], "command").children;
    assert_eq!(
        operations.iter().map(|f| &*f.key.label).collect::<Vec<_>>(),
        ["cargo test ...", "printf 'a\\nb' ..."]
    );
}

#[test]
fn shell_graph_keys_clip_raw_unicode_suffixes_and_action_ids() {
    for (arguments, expected) in [
        (
            json!({"command": " \n cargo test \n "}),
            "cargo test".to_string(),
        ),
        (
            json!({"command": "cargo test", "action": "run"}),
            "cargo test".into(),
        ),
        (json!({"command": " \n "}), String::new()),
        (
            json!({"command": format!("{}\nnext", "漢".repeat(80))}),
            "漢".repeat(80),
        ),
        (
            json!({"command": format!("{}\nnext", "漢".repeat(78))}),
            format!("{} .", "漢".repeat(78)),
        ),
        (
            json!({"action": "poll", "id": " job\nignored "}),
            "poll  job ...".into(),
        ),
        (json!({"action": "stop", "id": " a "}), "stop  a".into()),
        (
            json!({"hypothesis": "not the legacy command field"}),
            String::new(),
        ),
    ] {
        let call = ToolCall {
            name: "shell".into(),
            arguments,
            ..Default::default()
        };
        let meta = GraphMeta::tool(&call, "shell", &"unrelated Chart preview".into());
        assert_eq!(meta.operation().unwrap().as_ref(), expected);
    }
}

fn session(nodes: Vec<Node>) -> SessionTimeline {
    SessionTimeline {
        watched: true,
        turns: [Arc::new(TurnSpans {
            entry: 0,
            finished: true,
            nodes: nodes.into(),
            busy: Busy::default(),
            bounds: Box::new([]),
        })]
        .into_iter()
        .collect(),
        ..Default::default()
    }
}

// These are wall-time slices,
// aggregate call time, and summed turn invocation time, respectively.
#[test]
fn pinned_slices_clip_before_aggregation_and_keep_inclusive_distinct() {
    let (t, now) = fixture();
    let timeline = derived(&t, now);
    let start = t.turns().next().unwrap().start.timestamp_millis();
    for (from, to, expected) in [
        (0, 10_000, 10_000),
        (8_100, 11_100, 3_000),
        (28_000, 36_000, 12_000),
        (100_000, 120_000, 0),
    ] {
        assert_eq!(
            built(&timeline, Some((start + from, start + to)), now).aggregate_ms,
            expected,
            "slice {from}..{to}"
        );
    }
    assert_eq!(
        built(&timeline, Some((start + 28_000, start + 36_000)), now).inclusive_ms,
        8_000
    );
    assert_eq!(built(&timeline, None, now).inclusive_ms, 73_000);
}

// pinned depth_tests.rs:231-273: the same two parallel three-second
// children cover only three seconds of the twelve-second invocation.
#[test]
fn parallel_descendants_use_union_for_self_and_sum_for_aggregate() {
    let (t, now) = fixture();
    let timeline = derived(&t, now);
    let nodes = &timeline.turns.get(0).unwrap().nodes;
    let at = nodes
        .iter()
        .position(|n| n.span.label.starts_with("codemode "))
        .unwrap();
    let parent = nodes[at].clone();
    let child_node = nodes[at + 1].clone();
    let own = session(vec![
        nodes[0].clone(),
        parent,
        child_node.clone(),
        child_node,
    ]);
    let graph = built(&own, None, now);
    let leaf = child(child(&graph.children[0], "tools"), "codemode");
    assert_eq!((leaf.aggregate_ms, leaf.inclusive_ms), (15_000, 12_000));
    assert_eq!(child(leaf, "Unattributed within call").aggregate_ms, 9_000);
}

// pinned depth_tests.rs:277-313, represented by the current flat nodes
// and one followed child session, rather than the deleted source tree.
#[test]
fn followed_turn_containers_flatten_and_leave_gaps_as_self() {
    let mut call = node(Kind::Subagent, "call", 0, 12_000, 1);
    call.graph = GraphMeta::Subagent("task".into());
    call.child = Some(("".into(), "child".into()));
    let own = session(vec![node(Kind::Turn, "prompt", 0, 12_000, 0), call]);
    let child_timeline = session(vec![
        node(Kind::Turn, "child prompt", 0, 12_000, 0),
        node(Kind::Model, "historical", 0, 3_000, 1),
        node(Kind::Model, "historical", 6_000, 9_000, 1),
    ]);
    let key = SessionKey::new("m", "child");
    let graph = aggregate(
        &SessionKey::new("m", "root"),
        &own,
        &[GraphChild {
            key: &key,
            timeline: &child_timeline,
        }],
        None,
        12_000,
    );
    let leaf = child(child(&graph.children[0], "subagent"), "task");
    assert_eq!((leaf.aggregate_ms, leaf.inclusive_ms), (12_000, 12_000));
    assert_eq!(child(leaf, "Unattributed within call").aggregate_ms, 6_000);
    assert_eq!(child(leaf, "historical").aggregate_ms, 6_000);
    assert!(leaf.children.iter().all(|f| f.key.kind != Some(Kind::Turn)));
}

#[test]
fn queued_child_work_covers_time_and_multiple_turn_gaps_stay_self() {
    let mut call = node(Kind::Subagent, "call", 0, 12, 1);
    call.graph = GraphMeta::Subagent("task".into());
    call.child = Some(("".into(), "child".into()));
    let own = session(vec![node(Kind::Turn, "p", 0, 12, 0), call]);
    let mut followed = session(vec![
        node(Kind::Turn, "child one", 0, 3, 0),
        node(Kind::Queued, "queued call", -1, 4, 1),
    ]);
    let second = session(vec![
        node(Kind::Turn, "child two", 6, 9, 0),
        node(Kind::Model, "m", 6, 9, 1),
    ]);
    followed
        .turns
        .push(Arc::clone(second.turns.get(0).unwrap()));
    let key = SessionKey::new("m", "child");
    let graph = aggregate(
        &SessionKey::new("m", "root"),
        &own,
        &[GraphChild {
            key: &key,
            timeline: &followed,
        }],
        None,
        12,
    );
    let task = child(child(&graph.children[0], "subagent"), "task");
    assert_eq!(task.aggregate_ms, 12);
    assert_eq!(
        child(task, "queued").aggregate_ms,
        3,
        "also clipped to child turn"
    );
    assert_eq!(child(task, "Unattributed within call").aggregate_ms, 6);
}

// pinned depth_tests.rs:316-338.
#[test]
fn historical_model_is_not_replaced_by_next_turn_settings() {
    let (mut t, now) = fixture();
    t.state.session.settings.model = "different-next-model".into();
    t.state.session.settings.effort = "high".into();
    let graph = built(&derived(&t, now), None, now);
    for turn in &graph.children {
        let models: Vec<_> = turn
            .children
            .iter()
            .filter(|c| c.key.kind == Some(Kind::Model))
            .collect();
        assert_eq!(models.len(), 1);
        assert_eq!(&*models[0].key.label, "gpt-6.1-sol");
    }
}

#[test]
fn long_hints_have_eighty_characters_without_the_chart_prefix() {
    let mut label = String::new();
    for (name, arguments, category) in [
        (
            "shell",
            json!({"command": "λ".repeat(100), "action": "run"}),
            "command",
        ),
        (
            "read_file",
            json!({"path": format!("/w/{}", "λ".repeat(100))}),
            "files",
        ),
        ("grep_files", json!({"query": "λ".repeat(100)}), "search"),
        ("subagent", json!({"task": "λ".repeat(100)}), "subagent"),
    ] {
        let tool = ToolCallItem {
            message_seq: 0,
            recorded_approval: None,
            human_shell: false,
            time: chrono::DateTime::from_timestamp_millis(0)
                .unwrap()
                .fixed_offset(),
            call: ToolCall {
                id: "a".into(),
                name: name.into(),
                arguments,
            },
            result: None,
            child: None,
        };
        let (chart, meta) = crate::timeline::tool_label(&tool, "/w", true, &mut label);
        let hint = crate::row::hints::shared_hint(&tool, "/w");
        let graph_hint = if name == "shell" {
            crate::row::tools::argument(&tool.call, "command")
        } else {
            &hint
        };
        let expected: String = graph_hint.chars().take(80).collect();
        assert_eq!(
            meta.operation().map(|s| &**s),
            Some(expected.as_str()),
            "{name}"
        );
        assert_eq!(expected.chars().count(), 80, "{name}: {hint}");
        let mut expected_chart = format!("{} {hint}", crate::row::tool_label(name));
        crate::timeline::cut(&mut expected_chart);
        assert_eq!(&*chart, expected_chart, "Chart label preserved");
        assert_eq!(
            meta.keys(&node(Kind::Tool, "irrelevant", 0, 1, 1).span)
                .0
                .label
                .as_ref(),
            category
        );
    }
}

#[test]
fn repeated_prompts_remain_separate_and_operation_kinds_stay_distinct() {
    let (t, now) = fixture();
    let mut timeline = (*derived(&t, now)).clone();
    let mut first = (**timeline.turns.get(0).unwrap()).clone();
    let expected = first.nodes[0].span.label.clone();
    // the transcript-derived prompt is normalized and cut before any merge.
    assert_eq!(expected.chars().count(), 80);
    first.nodes[0].span.label = "same prompt".into();
    let mut second = first.clone();
    second.entry += 1;
    timeline.turns = [Arc::new(first), Arc::new(second)].into_iter().collect();
    let graph = built(&timeline, None, now);
    assert_eq!(graph.children.len(), 2);
    assert_eq!(graph.children[0].inclusive_ms, 42_000);
    assert_ne!(graph.children[0].turn, graph.children[1].turn);
    let mut a = node(Kind::Tool, "a", 0, 10, 1);
    a.graph = GraphMeta::Tool("A".into());
    let mut b = a.clone();
    b.graph = GraphMeta::Tool("B".into());
    let mut c = a.clone();
    c.span.kind = Kind::Shell;
    let graph = built(
        &session(vec![node(Kind::Turn, "p", 0, 10, 0), a, b, c]),
        None,
        10,
    );
    assert_eq!(
        graph.children[0].children.len(),
        2,
        "same label, different kind"
    );
    assert_eq!(
        graph.children[0].children[0]
            .children
            .iter()
            .map(|c| &*c.key.label)
            .collect::<Vec<_>>(),
        ["A", "B"],
        "equal duration source order"
    );
}

#[test]
fn transcript_prompts_are_normalized_without_merging_turns() {
    let mut events = vec![
        serde_json::from_value::<Event>(json!({"seq": 1,
        "time": "2026-11-01T00:00:00Z", "type": "session", "session": {"id": "root"}}))
        .unwrap(),
    ];
    let prefix = "λ".repeat(76);
    for (index, text) in [
        format!("  do\n\t{prefix} first suffix"),
        format!("do {prefix} second suffix"),
    ]
    .into_iter()
    .enumerate()
    {
        for (kind, payload) in [
            ("turn.start", json!({"id": format!("t{index}")})),
            ("message", json!({"role": "user", "text": text})),
            ("message", json!({"role": "assistant", "text": "done"})),
            (
                "turn.end",
                json!({"id": format!("t{index}"), "status": "done"}),
            ),
        ] {
            let seconds = events.len();
            let mut event = json!({"seq": seconds + 1, "time": format!("2026-11-01T00:00:{seconds:02}Z"), "type": kind});
            event[kind.replace('.', "_")] = payload;
            events.push(serde_json::from_value::<Event>(event).unwrap());
        }
    }
    let now = events.last().unwrap().time.timestamp_millis();
    let timeline = derived(&Transcript::from_events(&events), now);
    let labels: Vec<_> = timeline
        .turns
        .iter()
        .map(|t| Arc::clone(&t.nodes[0].span.label))
        .collect();
    assert_eq!(labels.len(), 2);
    assert_eq!(labels[0], labels[1]);
    assert_eq!(labels[0].chars().count(), 80);
    assert!(!labels[0].contains('\n'));
    let graph = built(&timeline, None, now);
    assert_eq!(graph.children.len(), 2);
    assert!(graph.children.iter().all(|turn| turn.inclusive_ms == 3_000));
}

#[test]
fn metadata_reuses_short_hints_and_generic_names_keep_identity() {
    let hint: Arc<str> = "a command".into();
    for name in [
        "shell",
        "read_file",
        "write_file",
        "edit_file",
        "glob_files",
        "grep_files",
        "subagent",
    ] {
        let call = ToolCall {
            name: name.into(),
            arguments: json!({"command": hint.as_ref()}),
            ..Default::default()
        };
        let meta = GraphMeta::tool(&call, name, &hint);
        assert!(Arc::ptr_eq(meta.operation().unwrap(), &hint), "{name}");
    }
    for name in ["mcp__work__read", "mcp__work__write", "custom_tool"] {
        let display = crate::row::tool_label(name);
        assert_eq!(
            GraphMeta::tool(
                &ToolCall {
                    name: name.into(),
                    ..Default::default()
                },
                &display,
                &hint
            )
            .operation()
            .unwrap()
            .as_ref(),
            display
        );
    }
    let mut log = TimelineLog::default();
    let (t, now) = fixture();
    assert!(
        !log.current(
            &t,
            chrono::DateTime::from_timestamp_millis(now)
                .unwrap()
                .fixed_offset()
        )
        .watched
    );
    log.watch(true);
    let watched = log.current(
        &t,
        chrono::DateTime::from_timestamp_millis(now)
            .unwrap()
            .fixed_offset(),
    );
    assert!(watched.turns.iter().any(|turn| {
        turn.nodes
            .iter()
            .any(|node| node.graph.operation().is_some())
    }));
    log.watch(false);
    assert!(
        log.current(
            &t,
            chrono::DateTime::from_timestamp_millis(now)
                .unwrap()
                .fixed_offset()
        )
        .turns
        .is_empty()
    );
}

#[test]
fn many_distinct_siblings_merge_by_key_and_sort_stably() {
    let mut nodes = vec![node(Kind::Turn, "p", 0, 10, 0)];
    for _ in 0..2 {
        nodes.extend((0..10_000).map(|n| {
            let mut node = node(Kind::Tool, "Chart", 0, 10, 1);
            node.graph = GraphMeta::Tool(format!("operation {n}").into());
            node
        }));
    }
    let graph = built(&session(nodes), None, 10);
    let tools = child(&graph.children[0], "tools");
    assert_eq!(tools.children.len(), 10_000);
    assert_eq!(tools.aggregate_ms, 200_000);
    for (n, leaf) in tools.children.iter().enumerate() {
        assert_eq!(&*leaf.key.label, format!("operation {n}"));
        assert_eq!((leaf.aggregate_ms, leaf.inclusive_ms), (20, 20));
    }
}

#[test]
fn clipping_includes_queued_and_preserves_invocation_floors_before_merge() {
    let mut parent = node(Kind::Tool, "call", 0, 12, 1);
    parent.graph = GraphMeta::Tool("call".into());
    let mut second = parent.clone();
    second.span.start = 20;
    second.span.end = 32;
    let own = session(vec![
        node(Kind::Turn, "p", 0, 40, 0),
        parent,
        node(Kind::Model, "m", 0, 3, 2),
        node(Kind::Model, "m", 0, 3, 2),
        second,
        node(Kind::Queued, "chart call name", 32, 40, 1),
    ]);
    let graph = built(&own, None, 40);
    assert_eq!(
        child(child(&graph.children[0], "tools"), "call").aggregate_ms,
        27,
        "15 and 12 are floored before merging, not max(24,15)"
    );
    assert_eq!(child(&graph.children[0], "queued").aggregate_ms, 8);
    let clipped = built(&own, Some((5, 6)), 40);
    let leaf = child(child(&clipped.children[0], "tools"), "call");
    assert_eq!(
        (
            leaf.aggregate_ms,
            child(leaf, "Unattributed within call").aggregate_ms
        ),
        (1, 1)
    );
    for range in [(40, 50), (10, 10), (20, 10), (-10, 0)] {
        let empty = built(&own, Some(range), 40);
        assert_eq!((empty.aggregate_ms, empty.inclusive_ms), (0, 0));
        assert_eq!(empty.children, []);
    }
    assert_eq!(built(&SessionTimeline::default(), None, 0).aggregate_ms, 0);
}

#[test]
fn followed_intersections_respect_invocation_and_one_session_level() {
    let mut call = node(Kind::Subagent, "call", 10, 20, 1);
    call.graph = GraphMeta::Subagent("task".into());
    call.child = Some(("remote".into(), "child".into()));
    let own = session(vec![node(Kind::Turn, "p", 0, 30, 0), call]);
    let mut nested = node(Kind::Subagent, "nested", 0, 100, 1);
    nested.graph = GraphMeta::Subagent("nested".into());
    nested.child = Some(("remote".into(), "grandchild".into()));
    let child_timeline = session(vec![node(Kind::Turn, "child prompt", 0, 100, 0), nested]);
    let grandchild = session(vec![
        node(Kind::Turn, "grandchild", 0, 100, 0),
        node(Kind::Model, "hidden", 0, 100, 1),
    ]);
    let child_key = SessionKey::new("remote", "child");
    let grandchild_key = SessionKey::new("remote", "grandchild");
    let graph = aggregate(
        &SessionKey::new("m", "root"),
        &own,
        &[
            GraphChild {
                key: &child_key,
                timeline: &child_timeline,
            },
            GraphChild {
                key: &grandchild_key,
                timeline: &grandchild,
            },
        ],
        Some((15, 25)),
        100,
    );
    let task = child(child(&graph.children[0], "subagent"), "task");
    assert_eq!((task.aggregate_ms, task.inclusive_ms), (5, 5));
    let nested = child(child(task, "subagent"), "nested");
    assert_eq!(nested.children, []);
    let missing = built(&own, Some((15, 25)), 100);
    assert_eq!(
        missing.aggregate_ms, 5,
        "unknown children retain known invocation time"
    );
}

#[test]
fn open_work_uses_only_explicit_as_of_and_saturating_durations() {
    let mut turn = node(Kind::Turn, "p", 0, 10, 0);
    turn.span.open = true;
    let mut model = node(Kind::Model, "m", 0, 10, 1);
    model.span.open = true;
    let own = session(vec![turn, model]);
    assert_eq!(built(&own, None, 20).aggregate_ms, 20);
    assert_eq!(built(&own, Some((0, 15)), 100).aggregate_ms, 15);
    assert_eq!(
        built(&own, None, 1).aggregate_ms,
        10,
        "stored end is a lower bound"
    );
    let wide = session(vec![
        node(Kind::Turn, "p", i64::MIN, i64::MAX, 0),
        node(Kind::Model, "m", i64::MIN, i64::MAX, 1),
    ]);
    assert_eq!(built(&wide, None, 0).aggregate_ms, i64::MAX);
}

#[test]
fn turn_attribution_counts_overlap_once_and_retains_untimed_turns() {
    let timeline = session(vec![
        node(Kind::Turn, "sample", 0, 10_000, 0),
        node(Kind::Tool, "left", 1_000, 6_000, 1),
        node(Kind::Tool, "right", 3_000, 8_000, 1),
    ]);
    let graph = built(&timeline, None, 10_000);
    let turn = graph.children[0].turn.as_ref().unwrap();
    assert_eq!(
        (turn.activity_ms, turn.covered_ms, turn.end - turn.start),
        (10_000, 7_000, 10_000)
    );
    let graph = built(&timeline, Some((4_000, 7_000)), 10_000);
    let turn = graph.children[0].turn.as_ref().unwrap();
    assert_eq!((turn.activity_ms, turn.covered_ms), (5_000, 3_000));

    let timeline = session(vec![node(Kind::Turn, "untimed", 0, 10_000, 0)]);
    let graph = built(&timeline, None, 10_000);
    let turn = graph.children[0].turn.as_ref().unwrap();
    assert_eq!(
        (turn.activity_ms, turn.covered_ms, turn.end),
        (0, 0, 10_000)
    );
}

#[test]
fn profiler_splits_observations_without_inventing_missing_process_or_model_phases() {
    let mut model = node(Kind::Model, "provider", 0, 20, 1);
    model.graph = GraphMeta::FirstOutput(12);
    let mut shell = node(Kind::Shell, "cargo test", 20, 100, 1);
    shell.graph = GraphMeta::Command(
        "cargo test".into(),
        "call-1".into(),
        Some("cargo test".into()),
    );
    let mut history = session(vec![node(Kind::Turn, "debug", 0, 100, 0), model, shell]);
    history.measured_shells = Arc::new([("call-1".into(), Some((30, 75)))].into_iter().collect());
    let root = built(&history, Some((5, 88)), 100);
    let turn = child(&root, "debug");
    let model = child(turn, "provider");
    assert_eq!(child(model, "Before first output").inclusive_ms, 7);
    assert_eq!(child(model, "After first output").inclusive_ms, 8);
    let call = child(child(turn, "command"), "cargo test");
    assert_eq!(child(call, "Before process start").inclusive_ms, 10);
    assert_eq!(child(call, "Process lifetime").inclusive_ms, 45);
    assert_eq!(child(call, "After measured exit").inclusive_ms, 13);
    assert_eq!(call.inclusive_ms, 68);
    assert_eq!(call.aggregate_ms, 68);

    for proof in [None, Some((10, 75)), Some((30, 110))] {
        history.measured_shells = Arc::new([("call-1".into(), proof)].into_iter().collect());
        let next = built(&history, Some((5, 88)), 100);
        let call = child(child(child(&next, "debug"), "command"), "cargo test");
        assert_eq!(call.children.len(), 0);
        assert_eq!(call.inclusive_ms, 68);
    }
}

#[test]
fn hot_paths_coalesce_repeated_operations_without_folding_the_idle_gap_into_work() {
    let tool = |label: &str, start, end, row| {
        let mut span = node(Kind::Tool, label, start, end, 1);
        span.span.target = Some(RowId(row));
        span.graph = GraphMeta::Tool(label.into());
        span
    };
    let mut timeline = session(vec![
        node(Kind::Turn, "one", 0, 100, 0),
        tool("first", 10, 40, 1),
        tool("first", 20, 60, 1),
        tool("alternate", 20, 90, 3),
    ]);
    timeline.turns.push(Arc::new(TurnSpans {
        entry: 1,
        finished: true,
        nodes: vec![
            node(Kind::Turn, "two", 110, 140, 0),
            tool("first", 120, 140, 2),
            tool("alternate", 120, 140, 3),
        ]
        .into_boxed_slice(),
        busy: Busy::default(),
        bounds: Box::new([]),
    }));
    let key = SessionKey::new("m", "root");
    let profile =
        |group| profile_walk(&key, &timeline, &[], None, 140, group, &mut Walk::new(None)).unwrap();
    let (hot, w) = profile(Grouping::HotPaths);
    assert_eq!(w, 140);
    assert_eq!(hot.children.len(), 2);
    let operations = &child(&hot, "tools").children;
    assert_eq!(
        operations
            .iter()
            .map(|frame| (frame.key.label.as_ref(), frame.inclusive_ms, frame.target))
            .collect::<Vec<_>>(),
        [("first", 90, None), ("alternate", 90, Some(RowId(3)))]
    );
    assert_eq!(child(&hot, "Unattributed within turns").inclusive_ms, 30);
    let (turns, wt) = profile(Grouping::Turns);
    assert_eq!(wt, w);
    for view in [hot, turns] {
        let rendered = flame::Flame::build(&view, w, &mut Walk::new(None)).unwrap();
        assert_eq!(rendered.root().unwrap().weight(), 210);
    }
}

#[test]
fn a_grouped_frame_never_jumps_to_an_arbitrary_occurrence() {
    let mut one = node(Kind::Tool, "first", 0, 10, 1);
    let mut two = node(Kind::Tool, "second", 10, 20, 1);
    one.span.target = Some(RowId(1));
    two.span.target = Some(RowId(2));
    let timeline = session(vec![node(Kind::Turn, "turn", 0, 20, 0), one, two]);
    let clipped = built(&timeline, Some((0, 10)), 20);
    assert_eq!(
        child(child(&clipped, "turn"), "tools").target,
        Some(RowId(1))
    );
    let whole = built(&timeline, None, 20);
    assert_eq!(child(child(&whole, "turn"), "tools").target, None);
}

#[test]
fn shell_runs_with_matching_previews_keep_exact_identity() {
    let timeline = shell_history(&[
        "set -e\ncargo test",
        "set -e\ncargo test",
        "set -e\ncargo build",
    ]);
    let (graph, window) = profile_walk(
        &SessionKey::new("m", "root"),
        &timeline,
        &[],
        None,
        timeline.at,
        Grouping::HotPaths,
        &mut Walk::new(None),
    )
    .unwrap();
    let operations = &child(&graph, "command").children;
    assert_eq!(operations.len(), 2);
    assert_eq!(
        operations.iter().map(|f| f.aggregate_ms).sum::<i64>(),
        3_000
    );
    assert!(
        operations
            .iter()
            .any(|f| f.aggregate_ms == 2_000 && f.target.is_none())
    );
    assert!(
        operations
            .iter()
            .any(|f| f.aggregate_ms == 1_000 && f.target.is_some())
    );
    let flame = flame::Flame::build(&graph, window, &mut Walk::new(None)).unwrap();
    let mut bars = Vec::new();
    flame.visible(2, 0..flame.root().unwrap().end, 1, |_, bar| {
        bars.push((bar.id, bar.label.clone()));
    });
    assert_eq!(bars.len(), 2);
    assert_ne!(bars[0].0, bars[1].0);
    assert_ne!(bars[0].1, bars[1].1);
}
