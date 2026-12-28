use super::*;
use std::sync::{Arc, Mutex};
#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // each bool is an independent fixture knob a single test toggles.
struct World {
    nodes: HashMap<String, Node>,
    unread: Vec<u32>,
    children: HashMap<String, Vec<String>>,
    actions: usize,
    fail_after_dispatch: bool,
    reject_drop: bool,
    deny_first_child: bool,
    deny_all_children: bool,
    child_reads: usize,
    child_error: Option<&'static str>,
    capture: Option<(Value, Vec<u8>)>,
    capture_stop: Option<CaptureStop>,
    capture_calls: usize,
    // chord knobs: when chord_block is on, a press runs the real ledger and
    // its second post blocks until the outer turn is cancelled, so an
    // in-flight execute can be observed while another thread holds close().
    chord_block: bool,
    posts: usize,
    blocked: bool,
    released: Vec<u16>,
    dropped: usize,
    // release_input knobs: the entry probe reports held_controls keys; the
    // re-probe reports them again only when held_still is set. An unreachable
    // helper fails before any dispatch; a failed release keeps the pass honest.
    probes: usize,
    held_controls: usize,
    held_still: bool,
    release_unreachable: bool,
    release_fails: bool,
    release_posts: Vec<crate::Input>,
    // backend read calls total; ref-wait tests count polls through them.
    reads: usize,
    // deterministic poll-boundary change: after `flip_after` reads of
    // `flip_id`, the stored node changes value/state or vanishes. This stands
    // in for the annex's ~120 ms mid-wait change at the 40 ms poll cadence,
    // without real-clock scheduling in the assertion.
    flip_id: String,
    flip_after: usize,
    flip_seen: usize,
    flip_done: bool,
    flip_value: Option<String>,
    flip_state: Option<(&'static str, bool)>,
    expire: bool,
    // on the `cancel_reads`-th backend read, cancel through the context so the
    // between-polls pause observes it before any further poll.
    cancel_reads: usize,
}
enum CaptureStop {
    Cancel,
    Expire,
}
struct Fake(Arc<Mutex<World>>, Vec<u32>);
impl Drop for Fake {
    fn drop(&mut self) {
        self.0.lock().unwrap().dropped += 1;
    }
}
impl Backend for Fake {
    fn diagnostics(&mut self, _: &Context<'_>) -> Result<Value> {
        Ok(json!({"fake":true}))
    }
    fn windows(&mut self, _: &Context<'_>) -> Result<Vec<Node>> {
        let mut windows: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .nodes
            .values()
            .filter(|node| node.role == "window")
            .cloned()
            .collect();
        windows.sort_by(|a, b| a.id.cmp(&b.id));
        self.1.clone_from(&self.0.lock().unwrap().unread);
        Ok(windows)
    }
    fn unread(&self) -> &[u32] {
        &self.1
    }
    fn read(&mut self, node: &Node, _: &Node, cx: &Context<'_>) -> Result<Node> {
        let mut world = self.0.lock().unwrap();
        world.reads += 1;
        if world.cancel_reads > 0 && world.reads >= world.cancel_reads {
            cx.cancelled.store(true, Ordering::Release);
        }
        if node.id == world.flip_id && !world.flip_done {
            world.flip_seen += 1;
            if world.flip_seen > world.flip_after {
                world.flip_done = true;
                if world.expire {
                    let id = world.flip_id.clone();
                    world.nodes.remove(&id);
                } else {
                    let id = world.flip_id.clone();
                    let value = world.flip_value.clone();
                    let state = world.flip_state;
                    let target = world.nodes.get_mut(&id).unwrap();
                    if let Some(value) = value {
                        target.value = Some(value);
                    }
                    if let Some((name, wanted)) = state {
                        target.states.insert(name.into(), wanted);
                    }
                }
            }
        }
        world
            .nodes
            .get(&node.id)
            .cloned()
            .ok_or_else(|| Failure::new("STALE_REF", "removed native object"))
    }
    fn child(&mut self, node: &Node, index: usize, _: &Context<'_>) -> Result<Node> {
        let mut world = self.0.lock().unwrap();
        world.child_reads += 1;
        if let Some(code) = world.child_error {
            return Err(Failure::new(code, "interrupted before child read"));
        }
        if world.deny_all_children {
            return Err(Failure::new("PERMISSION_DENIED", "denied child"));
        }
        if world.deny_first_child && index == 0 && node.id == "window" {
            return Err(Failure::new("PERMISSION_DENIED", "denied child"));
        }
        Ok(world.nodes[&world.children[&node.id][index]].clone())
    }
    fn act(
        &mut self,
        request: &Request,
        _target: Option<&Node>,
        cx: &Context<'_>,
    ) -> Result<Value> {
        let reject = self.0.lock().unwrap().reject_drop && request.action() == "physical_drag";
        if reject {
            // the drop rejection flows through the real ledger so the error
            // envelope is shaped by sequence::deliver, not constructed by hand.
            return super::sequence::deliver(drag_events(), cx, |input, cleanup, _| {
                if cleanup {
                    Ok(())
                } else if input.kind == "up" {
                    Err(Failure::new(
                        "STALE_REF",
                        "input point no longer belongs to target window",
                    ))
                } else {
                    Ok(())
                }
            });
        }
        if self.0.lock().unwrap().chord_block && request.action() == "press" {
            // the second chord post blocks until the outer turn is cancelled:
            // an in-flight execute that close() must wait for.
            let world = self.0.clone();
            let events = crate::input::key_inputs(&request.chord()).unwrap();
            return super::sequence::deliver(events, cx, move |input, cleanup, post_cx| {
                let mut world = world.lock().unwrap();
                if cleanup {
                    world.released.push(input.key);
                    return Ok(());
                }
                world.posts += 1;
                let first = world.posts == 1;
                if !first {
                    world.blocked = true;
                }
                drop(world);
                if first {
                    return Ok(());
                }
                while !post_cx.cancelled.load(Ordering::Acquire) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(Failure::new("CANCELLED", "interrupted mid-chord"))
            });
        }
        let mut world = self.0.lock().unwrap();
        world.actions += 1;
        if world.fail_after_dispatch {
            Err(Failure::new("TIMEOUT", "late reply").uncertain().reset())
        } else {
            Ok(json!({"delivery":"delivered_unverified","retry_safe":false}))
        }
    }
    fn release_input(&mut self, cx: &Context<'_>) -> Result<Value> {
        let world = self.0.clone();
        super::recovery::recover(
            cx,
            |op, data, _mutation| {
                let mut world = world.lock().unwrap();
                if world.release_unreachable {
                    return Err(Failure::new("TIMEOUT", "helper died").uncertain().reset());
                }
                if op == "held" {
                    world.probes += 1;
                    let held = world.probes == 1 || world.held_still;
                    let keys: Vec<u64> = if held {
                        (0..u64::try_from(world.held_controls).unwrap_or(0)).collect()
                    } else {
                        Vec::new()
                    };
                    return Ok(
                        json!({"modifiers":[],"buttons":[],"keys":keys,"pointer":{"x":0.0,"y":0.0}}),
                    );
                }
                if world.release_fails {
                    return Err(Failure::new("TIMEOUT", "release lost").uncertain());
                }
                world
                    .release_posts
                    .push(serde_json::from_value(data["input"].clone()).unwrap());
                Ok(json!({"delivery":"delivered_unverified","retry_safe":false}))
            },
            super::recovery::macos_probe,
        )
    }
    fn screenshot(&mut self, _: Option<&Node>, cx: &Context<'_>) -> Result<(Value, Vec<u8>)> {
        let mut world = self.0.lock().unwrap();
        world.capture_calls += 1;
        match world.capture_stop {
            Some(CaptureStop::Cancel) => cx.cancelled.store(true, Ordering::Release),
            Some(CaptureStop::Expire) => {
                std::thread::sleep(cx.deadline.saturating_duration_since(Instant::now()));
            }
            None => {}
        }
        world
            .capture
            .clone()
            .ok_or_else(|| Failure::new("UNSUPPORTED", "fake capture"))
    }
}
fn setup() -> (Computer, Arc<Mutex<World>>) {
    let world = Arc::new(Mutex::new(World::default()));
    world.lock().unwrap().nodes.insert(
        "window".into(),
        Node {
            id: "window".into(),
            role: "window".into(),
            ..Default::default()
        },
    );
    (
        Computer {
            backend: Some(Box::new(Fake(world.clone(), Vec::new()))),
            ..Default::default()
        },
        world,
    )
}
#[allow(clippy::needless_pass_by_value)] // test calls read naturally as JSON literals.
fn run(computer: &mut Computer, args: Value) -> Value {
    let request = Request::parse(&args).unwrap();
    let cancelled = AtomicBool::new(false);
    let result = computer.execute(
        &request,
        &Context {
            cancelled: &cancelled,
            deadline: request.deadline(),
        },
    );
    serde_json::from_str(&result.text).unwrap()
}
fn handle(computer: &mut Computer) -> String {
    run(computer, json!({"action":"windows"}))["data"]["windows"][0]["window"]
        .as_str()
        .unwrap()
        .into()
}
fn add(world: &mut World, parent: &str, id: &str, name: &str) {
    world.nodes.insert(
        id.into(),
        Node {
            id: id.into(),
            name: name.into(),
            role: "button".into(),
            actions: vec!["click".into()],
            ..Default::default()
        },
    );
    let children = world.children.entry(parent.into()).or_default();
    children.push(id.into());
    world.nodes.get_mut(parent).unwrap().children = children.len();
}
fn capture_png() -> Vec<u8> {
    use image::ImageEncoder;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&[0, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    png
}
#[test]
fn screenshot_completion_respects_cancellation_before_validating_png() {
    for bytes in [capture_png(), b"invalid PNG".to_vec()] {
        let (mut computer, world) = setup();
        {
            let mut world = world.lock().unwrap();
            world.capture = Some((json!({}), bytes));
            world.capture_stop = Some(CaptureStop::Cancel);
        }
        let cancel = AtomicBool::new(false);
        let result = computer.execute(
            &Request::parse(&json!({"action":"screenshot"})).unwrap(),
            &Context {
                cancelled: &cancel,
                deadline: Instant::now() + Duration::from_secs(1),
            },
        );
        let body: Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(body["error"]["code"], "CANCELLED", "{body}");
        assert_eq!(body["error"]["delivery"], "not_delivered");
        assert_eq!(body["error"]["retry_safe"], true);
        assert!(result.failed);
        assert_eq!(result.image, Vec::<u8>::new());
    }
}
#[test]
fn screenshot_completion_respects_deadline_after_capture() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        world.capture = Some((json!({}), capture_png()));
        world.capture_stop = Some(CaptureStop::Expire);
    }
    let cancel = AtomicBool::new(false);
    let result = computer.execute(
        &Request::parse(&json!({"action":"screenshot"})).unwrap(),
        &Context {
            cancelled: &cancel,
            deadline: Instant::now() + Duration::from_millis(20),
        },
    );
    let body: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(body["error"]["code"], "TIMEOUT", "{body}");
    assert_eq!(world.lock().unwrap().capture_calls, 1);
    assert_eq!(body["error"]["delivery"], "not_delivered");
    assert!(result.failed);
    assert_eq!(result.image, Vec::<u8>::new());
}
#[test]
fn screenshot_normalization_preserves_image_and_geometry_validation() {
    let (mut computer, world) = setup();
    world.lock().unwrap().capture =
        Some((json!({"logical_width":1,"logical_height":1}), capture_png()));
    let cancel = AtomicBool::new(false);
    let observation = computer.execute(
        &Request::parse(&json!({"action":"screenshot"})).unwrap(),
        &Context {
            cancelled: &cancel,
            deadline: Instant::now() + Duration::from_secs(1),
        },
    );
    let image = image::load_from_memory(&observation.image).unwrap();
    assert_eq!((image.width(), image.height()), (1, 1));
    let result: Value = serde_json::from_str(&observation.text).unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["pixel_width"], 1);
    assert_eq!(result["data"]["pixels_per_point_x"], 1.0);
    world.lock().unwrap().capture = Some((json!({}), b"invalid PNG".to_vec()));
    let result = run(&mut computer, json!({"action":"screenshot"}));
    assert_eq!(result["error"]["code"], "LIMIT_EXCEEDED");
    world.lock().unwrap().capture = Some((
        json!({"logical_width":100,"logical_height":1}),
        capture_png(),
    ));
    let result = run(&mut computer, json!({"action":"screenshot"}));
    assert_eq!(result["error"]["code"], "ACTION_FAILED");
}
#[test]
#[allow(clippy::too_many_lines)] // keep full, compact and retained-node assertions together.
fn compact_projection_omits_only_defaults_and_keeps_full_retained_nodes() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        for (id, name, role, value) in [
            ("label", "同じ😀", "label", Some("同じ😀")),
            ("edit", "Editor", "text", Some("editable value")),
            (
                "truncated",
                "prefix...",
                "label",
                Some("prefix and full value"),
            ),
            ("protected", "Password", "text", None),
            ("empty", "Empty editor", "text", Some("")),
        ] {
            add(&mut world, "window", id, name);
            let node = world.nodes.get_mut(id).unwrap();
            node.role = role.into();
            node.value = value.map(str::to_owned);
            node.actions = if role == "text" {
                vec!["set_value".into()]
            } else {
                Vec::new()
            };
        }
        world.nodes.get_mut("truncated").unwrap().name_truncated = true;
        world
            .nodes
            .get_mut("edit")
            .unwrap()
            .states
            .insert("focused".into(), false);
    }
    let window = handle(&mut computer);
    let default = run(&mut computer, json!({"action":"snapshot","window":window}));
    let full = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"projection":"full"}),
    );
    let compact = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"projection":"compact"}),
    );
    let rows = compact["data"]["nodes"].as_array().unwrap();
    assert_eq!(
        rows[0],
        json!({"ref":rows[0]["ref"],"depth":0,"role":"window","name":"","children":5})
    );
    assert_eq!(rows[1]["value"], "同じ😀");
    assert!(rows[1].get("actions").is_none());
    assert_eq!(rows[2]["states"], json!({"focused":false}));
    assert_eq!(rows[3]["name_truncated"], true);
    assert_eq!(rows[3]["value"], "prefix and full value");
    assert!(rows[4].get("value").is_none());
    assert_eq!(rows[5]["value"], "");
    for (index, row) in rows.iter().enumerate() {
        let mut restored = row.clone();
        let fields = restored.as_object_mut().unwrap();
        fields.entry("name_truncated").or_insert(json!(false));
        fields.entry("value").or_insert(Value::Null);
        fields.entry("states").or_insert(json!({}));
        fields.entry("actions").or_insert(json!([]));
        for original in [&default, &full] {
            let mut expected = original["data"]["nodes"][index].clone();
            assert_eq!(
                expected["ref"]
                    .as_str()
                    .unwrap()
                    .rsplit_once(':')
                    .unwrap()
                    .1,
                row["ref"].as_str().unwrap().rsplit_once(':').unwrap().1,
            );
            expected["ref"] = row["ref"].clone();
            assert_eq!(restored, expected);
        }
        let retained = run(&mut computer, json!({"action":"get","ref":row["ref"]}));
        assert_eq!(retained["ok"], true);
        for field in [
            "role",
            "name",
            "value",
            "states",
            "actions",
            "name_truncated",
            "children",
        ] {
            assert_eq!(retained["data"][field], restored[field], "{field}");
        }
    }
    assert_eq!(world.lock().unwrap().child_reads, 15);
    for field in ["visited", "returned", "complete", "truncated", "reason"] {
        assert_eq!(compact["data"][field], full["data"][field]);
    }
    println!(
        "fixed-work response bytes: full={} compact={}",
        full.to_string().len(),
        compact.to_string().len()
    );
    assert!(compact.to_string().len() < full.to_string().len());
    let reference = rows[2]["ref"].clone();
    world.lock().unwrap().nodes.remove("edit");
    let removed = run(
        &mut computer,
        json!({"action":"set_value","ref":reference,"text":"do not edit"}),
    );
    assert_eq!(removed["error"]["code"], "STALE_REF");
    assert_eq!(world.lock().unwrap().actions, 0);
}

#[test]
fn compact_projection_validation_is_closed_and_action_specific() {
    for action in ["snapshot", "find", "wait"] {
        for projection in ["full", "compact"] {
            let mut args = json!({"action":action,"window":"w","projection":projection});
            if action != "snapshot" {
                args["name"] = "Target".into();
            }
            assert!(Request::parse(&args).is_ok());
        }
    }
    for projection in [
        json!("unknown"),
        json!("Compact"),
        json!(false),
        json!(0),
        Value::Null,
    ] {
        assert!(
            Request::parse(&json!({"action":"snapshot","window":"w","projection":projection}))
                .is_err()
        );
    }
    for action in ["get", "click", "windows", "screenshot"] {
        let mut args = json!({"action":action,"projection":"compact"});
        if matches!(action, "get" | "click") {
            args["ref"] = "@g:0".into();
        }
        assert!(Request::parse(&args).is_err());
    }
    assert_eq!(
        Request::schema()["projection"]["enum"],
        json!(["full", "compact"])
    );
}

#[test]
fn compact_projection_respects_output_budget_and_pages_without_skips() {
    let (mut computer, world) = setup();
    let names: Vec<_> = (0..600)
        .map(|i| {
            format!(
                "{i:03} {}",
                if i % 2 == 0 {
                    "\"😀".repeat(16)
                } else {
                    "x".repeat(64)
                }
            )
        })
        .collect();
    for (index, name) in names.iter().enumerate() {
        add(
            &mut world.lock().unwrap(),
            "window",
            &format!("c{index}"),
            name,
        );
    }
    let window = handle(&mut computer);
    let full = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"depth":1}),
    );
    let compact = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"depth":1,"projection":"compact"}),
    );
    assert_eq!(full["data"]["reason"], "output_limit");
    assert_eq!(compact["data"]["reason"], "output_limit");
    assert!(
        compact["data"]["returned"].as_u64().unwrap() > full["data"]["returned"].as_u64().unwrap()
    );
    println!(
        "bounded rows: full={} compact={}; response bytes: full={} compact={}",
        full["data"]["returned"],
        compact["data"]["returned"],
        full.to_string().len(),
        compact.to_string().len()
    );
    let first_ref = compact["data"]["nodes"][0]["ref"].clone();
    let mut root = first_ref.clone();
    let mut offset = json!(0);
    let mut observed = Vec::new();
    for _ in 0..10 {
        let page = run(
            &mut computer,
            json!({"action":"snapshot","window":window,"root":root,"mode":"subtree","child_offset":offset,"projection":"compact"}),
        );
        assert!(page.to_string().len() <= 60 * 1024);
        let nodes = page["data"]["nodes"].as_array().unwrap();
        observed.extend(
            nodes
                .iter()
                .skip(1)
                .map(|node| node["name"].as_str().unwrap().to_owned()),
        );
        root = nodes[0]["ref"].clone();
        offset = page["data"]["next_child_offset"].clone();
        if offset.is_null() {
            break;
        }
        assert_eq!(page["data"]["complete"], false);
        assert_eq!(page["data"]["reason"], "output_limit");
    }
    assert!(offset.is_null(), "did not exhaust bounded sibling pages");
    assert_eq!(observed, names);
    for _ in 0..8 {
        run(
            &mut computer,
            json!({"action":"snapshot","window":window,"max_nodes":1,"projection":"compact"}),
        );
    }
    let expired = run(&mut computer, json!({"action":"get","ref":first_ref}));
    assert_eq!(expired["error"]["code"], "STALE_REF");
}

#[test]
fn compact_searches_preserve_incompleteness_and_matching_state() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "denied", "Target");
        add(&mut world, "window", "allowed", "Target");
        world.deny_first_child = true;
        world
            .nodes
            .get_mut("allowed")
            .unwrap()
            .states
            .insert("checked".into(), false);
    }
    let window = handle(&mut computer);
    for action in ["find", "wait"] {
        let result = run(
            &mut computer,
            json!({"action":action,"window":window,"name":"Target","state":"!checked","projection":"compact"}),
        );
        assert_eq!(result["data"]["visited"], 3);
        assert_eq!(result["data"]["returned"], 1);
        assert_eq!(result["data"]["complete"], false);
        assert_eq!(result["data"]["reason"], "PERMISSION_DENIED");
        assert_eq!(result["data"]["nodes"][0]["states"]["checked"], false);
    }
}

#[test]
fn lower_node_budgets_bound_native_child_reads_and_preserve_exact_completion() {
    let (mut computer, world) = setup();
    for index in 0..30 {
        add(
            &mut world.lock().unwrap(),
            "window",
            &format!("c{index}"),
            &format!("Child {index}"),
        );
    }
    let window = handle(&mut computer);
    let snapshot = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"depth":1,"max_nodes":20}),
    );
    assert_eq!(snapshot["data"]["visited"], 20);
    assert_eq!(snapshot["data"]["returned"], 20);
    assert_eq!(snapshot["data"]["reason"], "node_limit");
    assert_eq!(world.lock().unwrap().child_reads, 19);
    let complete = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"depth":1,"max_nodes":31}),
    );
    assert_eq!(complete["data"]["complete"], true);
    assert_eq!(complete["data"]["visited"], 31);
    let default = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"depth":1}),
    );
    let explicit = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"depth":1,"max_nodes":500}),
    );
    assert_eq!(default["data"]["visited"], explicit["data"]["visited"]);
    assert_eq!(default["data"]["complete"], explicit["data"]["complete"]);
}

#[test]
fn lower_node_budgets_page_without_skips_and_charge_denied_children() {
    let (mut computer, world) = setup();
    for index in 0..5 {
        add(
            &mut world.lock().unwrap(),
            "window",
            &format!("c{index}"),
            &format!("Child {index}"),
        );
    }
    let window = handle(&mut computer);
    let snapshot = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"max_nodes":1}),
    );
    let mut root = snapshot["data"]["nodes"][0]["ref"].clone();
    let mut offset = json!(0);
    let mut names = Vec::new();
    for _ in 0..3 {
        let page = run(
            &mut computer,
            json!({"action":"snapshot","window":window,"root":root,"mode":"subtree","child_offset":offset,"max_nodes":3}),
        );
        let nodes = page["data"]["nodes"].as_array().unwrap();
        names.extend(nodes.iter().skip(1).map(|node| node["name"].clone()));
        root = nodes[0]["ref"].clone();
        offset = page["data"]["next_child_offset"].clone();
        assert!(page["data"]["visited"].as_u64().unwrap() <= 3);
        if offset.is_null() {
            break;
        }
    }
    assert!(
        offset.is_null(),
        "bounded pages did not exhaust the siblings"
    );
    assert_eq!(
        names,
        vec![
            json!("Child 0"),
            json!("Child 1"),
            json!("Child 2"),
            json!("Child 3"),
            json!("Child 4")
        ]
    );
    assert_eq!(world.lock().unwrap().child_reads, 5);
    let minimum = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"root":root,"mode":"subtree","child_offset":0,"max_nodes":2}),
    );
    assert_eq!(minimum["data"]["visited"], 2);
    assert_eq!(minimum["data"]["returned"], 2);
    assert_eq!(minimum["data"]["next_child_offset"], 1);
    world.lock().unwrap().deny_all_children = true;
    let page = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"root":root,"mode":"subtree","child_offset":0,"max_nodes":3}),
    );
    assert_eq!(page["data"]["visited"], 3);
    assert_eq!(page["data"]["returned"], 1);
    assert_eq!(page["data"]["next_child_offset"], 2);
    assert_eq!(world.lock().unwrap().child_reads, 8);
}

#[test]
fn lower_node_budgets_keep_partial_matches_and_bounded_wait_details() {
    let (mut computer, world) = setup();
    for index in 0..5 {
        add(
            &mut world.lock().unwrap(),
            "window",
            &format!("c{index}"),
            &format!("Child {index}"),
        );
    }
    let window = handle(&mut computer);
    let found = run(
        &mut computer,
        json!({"action":"find","window":window,"name":"Child 0","max_nodes":2}),
    );
    assert_eq!(found["ok"], true);
    assert_eq!(found["data"]["complete"], false);
    let reference = found["data"]["nodes"][0]["ref"].clone();
    assert_eq!(
        run(&mut computer, json!({"action":"get","ref":reference}))["data"]["name"],
        "Child 0"
    );
    let maps = computer.snapshots.len();
    let missing = run(
        &mut computer,
        json!({"action":"find","window":window,"name":"Child 4","max_nodes":2}),
    );
    assert_eq!(missing["error"]["code"], "LIMIT_EXCEEDED");
    assert_eq!(missing["error"]["details"]["visited"], 2);
    assert_eq!(computer.snapshots.len(), maps);
    let timeout = run(
        &mut computer,
        json!({"action":"wait","window":window,"name":"Missing","max_nodes":2,"timeout_ms":30}),
    );
    assert_eq!(timeout["error"]["code"], "TIMEOUT");
    assert_eq!(timeout["error"]["details"]["visited"], 2);
    assert_eq!(timeout["error"]["details"]["reason"], "node_limit");
    assert_eq!(computer.snapshots.len(), maps);
}

#[test]
fn node_budget_validation_is_action_specific_and_paging_makes_progress() {
    for action in ["snapshot", "find", "wait"] {
        for maximum in [1, 500] {
            let mut args = json!({"action":action,"window":"w","max_nodes":maximum});
            if action != "snapshot" {
                args["name"] = "Target".into();
            }
            assert!(Request::parse(&args).is_ok());
        }
    }
    for value in [
        json!(0),
        json!(-1),
        json!(501),
        json!(1.5),
        json!("20"),
        Value::Null,
    ] {
        assert!(
            Request::parse(&json!({"action":"snapshot","window":"w","max_nodes":value})).is_err()
        );
    }
    for action in ["windows", "get", "click"] {
        let mut args = json!({"action":action,"max_nodes":20});
        if action != "windows" {
            args["ref"] = "@g:0".into();
        }
        assert!(Request::parse(&args).is_err());
    }
    assert!(Request::parse(&json!({"action":"snapshot","window":"w","root":"@g:0","mode":"subtree","child_offset":0,"max_nodes":1})).is_err());
    assert!(Request::parse(&json!({"action":"snapshot","window":"w","root":"@g:0","mode":"subtree","child_offset":0,"max_nodes":2})).is_ok());
    assert_eq!(Request::schema()["max_nodes"]["maximum"], 500);
}

#[test]
fn empty_search_errors_retain_bounded_observation_details() {
    for (scenario, code, reason, visited) in [
        ("complete", "ELEMENT_NOT_FOUND", None, 1),
        ("depth", "LIMIT_EXCEEDED", Some("depth_limit"), 2),
        ("nodes", "LIMIT_EXCEEDED", Some("node_limit"), 500),
        ("denied", "PERMISSION_DENIED", Some("PERMISSION_DENIED"), 2),
        ("timeout", "TIMEOUT", Some("TIMEOUT"), 2),
        ("cancelled", "CANCELLED", Some("CANCELLED"), 2),
    ] {
        let (mut computer, world) = setup();
        {
            let mut world = world.lock().unwrap();
            match scenario {
                "depth" => {
                    add(&mut world, "window", "group", "Group");
                    add(&mut world, "group", "child", "Child");
                }
                "nodes" => {
                    world.nodes.get_mut("window").unwrap().children = 1000;
                    world.deny_all_children = true;
                }
                "denied" | "timeout" | "cancelled" => {
                    world.nodes.get_mut("window").unwrap().children = 1;
                    world.child_error = Some(code);
                }
                _ => {}
            }
        }
        let w = handle(&mut computer);
        let result = run(
            &mut computer,
            json!({"action":"find","window":w,"name":"absent","depth":1}),
        );
        assert_eq!(result["error"]["code"], code, "{scenario}: {result}");
        assert_eq!(
            result["error"]["details"],
            json!({"visited":visited,"returned":0,"complete":reason.is_none(),"truncated":reason.is_some(),"reason":reason}),
            "{scenario}: {result}"
        );
        assert!(result.get("data").is_none());
        assert_eq!(result["error"]["delivery"], "not_delivered");
        assert_eq!(result["error"]["retry_safe"], true);
        assert!(result.to_string().len() < 1024);
        assert!(computer.snapshots.is_empty());
    }
}

#[test]
fn request_errors_do_not_echo_untrusted_field_names() {
    let key = "untrusted-field-".repeat(200);
    let mut args = json!({"action":"windows"});
    args[&key] = true.into();
    let error = Request::parse(&args).unwrap_err();
    assert!(!error.message.contains(&key));
    assert!(error.message.len() < 256);
}

#[test]
fn request_shape_rejects_irrelevant_fields_before_effects() {
    for value in [
        json!({}),
        json!({"action":"click","ref":"@a:0","x":1}),
        json!({"action":"snapshot","window":"w","depth":21}),
        json!({"action":"type","ref":"r","text":""}),
        json!({"action":"physical_click","space":"window","x":0,"y":0}),
        json!({"action":"wait","window":"w"}),
        json!({"action":"press","key":"Ctrl+Unknown"}),
        // the optional keyboard focus guard target must keep the window type.
        json!({"action":"press","key":"Ctrl+A","window":123}),
        json!({"action":"physical_type","text":"hi","window":true}),
        json!({"action":"snapshot","window":"w","child_offset":0}),
        json!({"action":"snapshot","window":"w","mode":"subtree","root":"r","child_offset":-1}),
        json!({"action":"snapshot","window":"w","mode":"subtree","root":"r","child_offset":2_147_483_648_u64}),
        json!({"action":"snapshot","window":"w","mode":"subtree","root":"r","depth":2,"child_offset":0}),
    ] {
        assert!(Request::parse(&value).is_err(), "{value}");
    }
    assert!(Request::parse(&json!({"action":"set_value","ref":"r","text":""})).is_ok());
    // the focus guard target is optional on press and physical_type only.
    assert!(Request::parse(&json!({"action":"press","key":"Ctrl+A"})).is_ok());
    assert!(Request::parse(&json!({"action":"press","key":"Ctrl+A","window":"w"})).is_ok());
    assert!(Request::parse(&json!({"action":"physical_type","text":"hi"})).is_ok());
    assert!(Request::parse(&json!({"action":"physical_type","text":"hi","window":"w"})).is_ok());
}
#[test]
fn flat_subtree_pages_reach_siblings_beyond_the_observation_budget() {
    let (mut computer, world) = setup();
    for index in 0..600 {
        add(
            &mut world.lock().unwrap(),
            "window",
            &format!("child-{index}"),
            &format!("Child {index}"),
        );
    }
    let window = handle(&mut computer);
    let snapshot = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"depth":1}),
    );
    let mut root = snapshot["data"]["nodes"][0]["ref"].clone();
    let mut offset = 0;
    let mut names = Vec::new();
    let mut target = None;
    loop {
        let page = run(
            &mut computer,
            json!({"action":"snapshot","window":window,"mode":"subtree","root":root,"depth":1,"child_offset":offset}),
        );
        assert_eq!(page["ok"], true);
        let data = &page["data"];
        root = data["nodes"][0]["ref"].clone();
        assert!(data["visited"].as_u64().unwrap() <= 500);
        assert!(page.to_string().len() <= 64 * 1024);
        for node in data["nodes"].as_array().unwrap().iter().skip(1) {
            names.push(node["name"].as_str().unwrap().to_owned());
            if node["name"] == "Child 550" {
                target = Some(node["ref"].clone());
            }
        }
        if let Some(next) = data["next_child_offset"].as_u64() {
            assert!(next > offset);
            assert_eq!(
                usize::try_from(next).unwrap(),
                names.len(),
                "a page skipped an unreturned child"
            );
            offset = next;
        } else {
            break;
        }
    }
    assert_eq!(
        names,
        (0..600).map(|n| format!("Child {n}")).collect::<Vec<_>>()
    );
    assert_eq!(
        run(
            &mut computer,
            json!({"action":"click","ref":target.unwrap()})
        )["ok"],
        true
    );
    assert_eq!(world.lock().unwrap().actions, 1);
    let before = world.lock().unwrap().child_reads;
    let exhausted = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"mode":"subtree","root":root,"child_offset":1000}),
    );
    assert_eq!(exhausted["data"]["next_child_offset"], Value::Null);
    assert_eq!(exhausted["data"]["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(world.lock().unwrap().child_reads, before);
}
#[test]
fn large_window_lists_are_bounded_after_filtering() {
    let (mut computer, world) = setup();
    {
        let mut state = world.lock().unwrap();
        for index in 0..255 {
            let id = format!("{index:03}");
            state.nodes.insert(
                id.clone(),
                Node {
                    id,
                    role: "window".into(),
                    title: "\n".repeat(512),
                    app: "other".into(),
                    ..Default::default()
                },
            );
        }
        state.nodes.get_mut("window").unwrap().app = "target".into();
    }
    let listed = run(&mut computer, json!({"action":"windows"}));
    assert!(listed.to_string().len() < 64 * 1024);
    assert_eq!(listed["data"]["truncated"], true);
    let filtered = run(
        &mut computer,
        json!({"action":"wait_window","app":"target"}),
    );
    assert_eq!(filtered["ok"], true);
    assert_eq!(filtered["data"]["windows"][0]["app"], "target");
    assert_eq!(filtered["data"]["complete"], true);
}
/// two instances of one app share a display name and title; only the
/// process fields tell them apart, and a backend that cannot know them
/// leaves the keys out instead of reporting null.
fn two_viewers(world: &Arc<Mutex<World>>) {
    let mut state = world.lock().unwrap();
    for (id, pid, path) in [
        ("window", Some(41), Some("/Applications/ev-view.app")),
        (
            "window-scratch",
            Some(42),
            Some("/src/ev/target/debug/ev-view"),
        ),
        ("window-unknown", None, None),
    ] {
        state.nodes.insert(
            id.into(),
            Node {
                id: id.into(),
                role: "window".into(),
                app: "ev-view".into(),
                title: "ev".into(),
                pid,
                app_path: path.map(Into::into),
                ..Default::default()
            },
        );
    }
}
#[test]
fn window_rows_carry_the_owning_process() {
    let (mut computer, world) = setup();
    two_viewers(&world);
    let listed = run(&mut computer, json!({"action":"windows"}));
    let rows = listed["data"]["windows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["pid"], 41);
    assert_eq!(rows[0]["app_path"], "/Applications/ev-view.app");
    assert_eq!(rows[1]["pid"], 42);
    assert_eq!(rows[1]["app_path"], "/src/ev/target/debug/ev-view");
    assert!(rows[2].get("pid").is_none(), "{}", rows[2]);
    assert!(rows[2].get("app_path").is_none(), "{}", rows[2]);
    // handles stay stable when a listing repeats.
    let again = run(&mut computer, json!({"action":"windows"}));
    assert_eq!(again["data"]["windows"][1]["window"], rows[1]["window"]);
}
#[test]
fn wait_window_accepts_process_filters_alone() {
    for value in [
        json!({"action":"wait_window","pid":42}),
        json!({"action":"wait_window","app_path":"/src/ev/target/debug/ev-view"}),
        json!({"action":"wait_window","pid":42,"app_path":"/a","title":"ev","app":"ev-view","match":"contains"}),
        json!({"action":"wait_window","pid":2_147_483_647_u64}),
        json!({"action":"wait_window","app_path":"/".repeat(1024)}),
    ] {
        assert!(Request::parse(&value).is_ok(), "{value}");
    }
    for value in [
        json!({"action":"wait_window"}),
        json!({"action":"wait_window","pid":0}),
        json!({"action":"wait_window","pid":-1}),
        json!({"action":"wait_window","pid":2_147_483_648_u64}),
        json!({"action":"wait_window","pid":"42"}),
        json!({"action":"wait_window","pid":4.5}),
        json!({"action":"wait_window","app_path":""}),
        json!({"action":"wait_window","app_path":"/".repeat(1025)}),
        // windows still lists everything and takes no filters.
        json!({"action":"windows","pid":42}),
        json!({"action":"windows","app_path":"/a"}),
    ] {
        assert!(Request::parse(&value).is_err(), "{value}");
    }
}
#[test]
fn wait_window_selects_one_instance_by_process() {
    let (mut computer, world) = setup();
    two_viewers(&world);
    let pids = |result: &Value| -> Vec<Value> {
        assert_eq!(result["ok"], true, "{result}");
        result["data"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["pid"].clone())
            .collect()
    };
    let by_pid = run(&mut computer, json!({"action":"wait_window","pid":42}));
    assert_eq!(pids(&by_pid), [json!(42)]);
    let by_path = run(
        &mut computer,
        json!({"action":"wait_window","app_path":"/src/ev/target/debug/ev-view"}),
    );
    assert_eq!(pids(&by_path), [json!(42)]);
    // match applies to the path as it does to app and title.
    let contains = run(
        &mut computer,
        json!({"action":"wait_window","app_path":"EV-VIEW.APP","match":"contains"}),
    );
    assert_eq!(pids(&contains), [json!(41)]);
    let with_title = run(
        &mut computer,
        json!({"action":"wait_window","title":"ev","pid":41,"app_path":"/Applications/ev-view.app"}),
    );
    assert_eq!(pids(&with_title), [json!(41)]);
    // the same handle comes back whichever filter selected the window.
    let listed = run(&mut computer, json!({"action":"windows"}));
    assert_eq!(
        listed["data"]["windows"][1]["window"],
        by_pid["data"]["windows"][0]["window"]
    );
    // a row without the field never satisfies a stated filter, and
    // conflicting filters time out instead of matching either instance.
    for filters in [
        json!({"action":"wait_window","pid":43,"timeout_ms":1}),
        json!({"action":"wait_window","pid":41,"app_path":"/src/ev/target/debug/ev-view","timeout_ms":1}),
        json!({"action":"wait_window","title":"other","pid":42,"timeout_ms":1}),
    ] {
        let missed = run(&mut computer, filters.clone());
        assert_eq!(missed["error"]["code"], "TIMEOUT", "{filters}: {missed}");
    }
}
#[test]
fn wait_window_selects_windows_a_listing_did_not_see() {
    let (mut computer, world) = setup();
    two_viewers(&world);
    let before = run(&mut computer, json!({"action":"windows"}));
    let listing = before["data"]["listing"].clone();
    assert!(listing.is_string(), "{before}");
    let none = run(
        &mut computer,
        json!({"action":"wait_window","app":"ev-view","newer_than":listing,"timeout_ms":1}),
    );
    assert_eq!(none["error"]["code"], "TIMEOUT", "{none}");
    // a relaunch opens a third window with the same app and title.
    world.lock().unwrap().nodes.insert(
        "window-relaunched".into(),
        Node {
            id: "window-relaunched".into(),
            role: "window".into(),
            app: "ev-view".into(),
            title: "ev".into(),
            pid: Some(77),
            ..Default::default()
        },
    );
    let fresh = run(
        &mut computer,
        json!({"action":"wait_window","app":"ev-view","title":"ev","newer_than":listing}),
    );
    let rows = fresh["data"]["windows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{fresh}");
    assert_eq!(rows[0]["pid"], 77);
    // newer_than alone waits for any new window; wait_window records no listing.
    let alone = run(
        &mut computer,
        json!({"action":"wait_window","newer_than":listing}),
    );
    assert_eq!(alone["data"]["windows"].as_array().unwrap().len(), 1);
    assert!(alone["data"].get("listing").is_none(), "{alone}");
    // only the last four listings are kept.
    for _ in 0..4 {
        run(&mut computer, json!({"action":"windows"}));
    }
    let expired = run(
        &mut computer,
        json!({"action":"wait_window","newer_than":listing}),
    );
    assert_eq!(expired["error"]["code"], "STALE_REF", "{expired}");
    let unknown = run(
        &mut computer,
        json!({"action":"wait_window","newer_than":"nope"}),
    );
    assert_eq!(unknown["error"]["code"], "STALE_REF", "{unknown}");
    assert!(Request::parse(&json!({"action":"windows","newer_than":"x"})).is_err());
}
#[test]
fn a_listing_that_missed_an_app_calls_none_of_its_windows_newer() {
    let (mut computer, world) = setup();
    let open = |id: &str, pid| {
        world.lock().unwrap().nodes.insert(
            id.into(),
            Node {
                id: id.into(),
                role: "window".into(),
                app: "busy".into(),
                pid: Some(pid),
                ..Default::default()
            },
        );
    };
    world.lock().unwrap().unread = vec![42];
    let before = run(&mut computer, json!({"action":"windows"}));
    assert_eq!(before["data"]["complete"], false, "{before}");
    assert_eq!(before["data"]["truncated"], false);
    assert_eq!(before["data"]["reason"], "unread_apps");
    assert_eq!(before["data"]["unread_pids"], json!([42]));
    // the app answers again. its window may be older than the listing.
    world.lock().unwrap().unread.clear();
    open("older", 42);
    let listing = &before["data"]["listing"];
    let newer = json!({"action":"wait_window","app":"busy","newer_than":listing,"timeout_ms":1});
    let none = run(&mut computer, newer.clone());
    assert_eq!(none["error"]["code"], "TIMEOUT", "{none}");
    // other apps still have theirs, and a complete listing settles it.
    open("newer", 43);
    let found = run(&mut computer, newer);
    assert_eq!(found["data"]["windows"].as_array().unwrap().len(), 1);
    assert_eq!(found["data"]["windows"][0]["pid"], 43);
    let after = run(&mut computer, json!({"action":"windows"}));
    assert_eq!(after["data"]["complete"], true, "{after}");
    assert!(after["data"].get("unread_pids").is_none());
}
#[test]
fn a_listing_remembers_windows_its_output_truncated() {
    let (mut computer, world) = setup();
    {
        let mut state = world.lock().unwrap();
        for index in 0..200 {
            let id = format!("{index:03}");
            state.nodes.insert(
                id.clone(),
                Node {
                    id,
                    role: "window".into(),
                    title: "\n".repeat(512),
                    app: "other".into(),
                    ..Default::default()
                },
            );
        }
    }
    let listed = run(&mut computer, json!({"action":"windows"}));
    assert_eq!(listed["data"]["truncated"], true);
    let listing = listed["data"]["listing"].clone();
    let none = run(
        &mut computer,
        json!({"action":"wait_window","app":"other","newer_than":listing,"timeout_ms":1}),
    );
    assert_eq!(none["error"]["code"], "TIMEOUT", "{none}");
}
#[test]
fn truncated_labels_cannot_satisfy_exact_matches() {
    let label = format!("{}...", "a".repeat(509));
    assert!(!matches_label(&label, &label, "exact", true));
    assert!(matches_label(&label, &label, "exact", false));
    assert!(matches_label(&label, "aaa", "contains", true));
    assert!(!matches_label(&label, "...", "contains", true));
    let (mut computer, world) = setup();
    {
        let mut state = world.lock().unwrap();
        state.nodes.get_mut("window").unwrap().title = label.clone();
        state.nodes.get_mut("window").unwrap().title_truncated = true;
        add(&mut state, "window", "child", &label);
        state.nodes.get_mut("child").unwrap().name_truncated = true;
    }
    let filtered = run(
        &mut computer,
        json!({"action":"wait_window","title":label,"timeout_ms":1}),
    );
    assert_eq!(filtered["ok"], false);
    let window = handle(&mut computer);
    let search = run(
        &mut computer,
        json!({"action":"find","window":window,"name":label}),
    );
    assert_eq!(search["ok"], false);
}
#[test]
fn flat_page_completeness_ignores_unrequested_descendants() {
    let (mut computer, world) = setup();
    {
        let mut state = world.lock().unwrap();
        add(&mut state, "window", "container", "Container");
        add(&mut state, "container", "child", "Child");
    }
    let window = handle(&mut computer);
    let snapshot = run(&mut computer, json!({"action":"snapshot","window":window}));
    let root = snapshot["data"]["nodes"][0]["ref"].clone();
    let page = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"mode":"subtree","root":root,"child_offset":0}),
    );
    assert_eq!(page["data"]["next_child_offset"], Value::Null);
    assert_eq!(page["data"]["complete"], true);
    assert_eq!(page["data"]["truncated"], false);
}
#[test]
fn inaccessible_sibling_pages_advance_within_the_native_read_budget() {
    let (mut computer, world) = setup();
    {
        let mut state = world.lock().unwrap();
        for index in 0..600 {
            add(&mut state, "window", &format!("child-{index}"), "Hidden");
        }
    }
    let window = handle(&mut computer);
    let snapshot = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"depth":1}),
    );
    let root = snapshot["data"]["nodes"][0]["ref"].clone();
    world.lock().unwrap().deny_all_children = true;
    let first = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"mode":"subtree","root":root,"child_offset":0}),
    );
    assert_eq!(first["data"]["visited"], 500);
    assert_eq!(first["data"]["next_child_offset"], 499);
    assert_eq!(first["data"]["complete"], false);
    let root = first["data"]["nodes"][0]["ref"].clone();
    let second = run(
        &mut computer,
        json!({"action":"snapshot","window":window,"mode":"subtree","root":root,"child_offset":499}),
    );
    assert_eq!(second["data"]["visited"], 102);
    assert_eq!(second["data"]["next_child_offset"], Value::Null);
    assert_eq!(second["data"]["reason"], "PERMISSION_DENIED");
    assert_eq!(second["data"]["complete"], false);
}
#[test]
fn interrupted_child_pages_preserve_the_unreturned_offset() {
    for code in ["TIMEOUT", "CANCELLED"] {
        let (mut computer, world) = setup();
        for index in 0..10 {
            add(
                &mut world.lock().unwrap(),
                "window",
                &format!("child-{index}"),
                "Child",
            );
        }
        let window = handle(&mut computer);
        let snapshot = run(
            &mut computer,
            json!({"action":"snapshot","window":window,"depth":1}),
        );
        let root = snapshot["data"]["nodes"][0]["ref"].clone();
        world.lock().unwrap().child_error = Some(code);
        let before = world.lock().unwrap().child_reads;
        let page = run(
            &mut computer,
            json!({"action":"snapshot","window":window,"mode":"subtree","root":root,"child_offset":3}),
        );
        assert_eq!(page["data"]["next_child_offset"], 3);
        assert_eq!(page["data"]["reason"], code);
        assert_eq!(world.lock().unwrap().child_reads, before + 1);
    }
}
#[test]
fn generations_survive_windows_but_expire_after_eight_maps() {
    let (mut computer, _) = setup();
    let w = handle(&mut computer);
    let snapshot = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snapshot["data"]["nodes"][0]["ref"].clone();
    assert_eq!(handle(&mut computer), w);
    assert_eq!(
        run(&mut computer, json!({"action":"get","ref":reference}))["ok"],
        true
    );
    for _ in 0..8 {
        assert_eq!(
            run(&mut computer, json!({"action":"snapshot","window":w}))["ok"],
            true
        );
    }
    assert_eq!(
        run(&mut computer, json!({"action":"get","ref":reference}))["error"]["code"],
        "STALE_REF"
    );
}
#[test]
fn refs_are_session_scoped_and_detect_removed_native_objects() {
    let (mut first, world) = setup();
    let (mut second, _) = setup();
    let w = handle(&mut first);
    add(&mut world.lock().unwrap(), "window", "target", "Target");
    let snap = run(&mut first, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    assert_eq!(
        run(&mut second, json!({"action":"get","ref":reference}))["error"]["code"],
        "STALE_REF"
    );
    world.lock().unwrap().nodes.remove("target");
    assert_eq!(
        run(&mut first, json!({"action":"click","ref":reference}))["error"]["code"],
        "STALE_REF"
    );
    assert_eq!(world.lock().unwrap().actions, 0);
}
#[test]
fn deep_search_and_root_narrowing_reach_beyond_display_and_whole_window_budget() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        let mut parent = "window".to_owned();
        for i in 0..6 {
            let id = format!("deep{i}");
            add(
                &mut world,
                &parent,
                &id,
                if i == 5 { "Deep target" } else { "Group" },
            );
            parent = id;
        }
        for i in 0..550 {
            add(&mut world, "deep2", &format!("wide{i}"), "Wide");
        }
    }
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    assert_eq!(snap["data"]["complete"], false);
    let deep = run(
        &mut computer,
        json!({"action":"find","window":w,"name":"Deep target"}),
    );
    assert_eq!(deep["ok"], true);
    let group = run(
        &mut computer,
        json!({"action":"find","window":w,"name":"Group"}),
    );
    let root = group["data"]["nodes"][2]["ref"].clone();
    let narrowed = run(
        &mut computer,
        json!({"action":"snapshot","window":w,"root":root,"mode":"subtree"}),
    );
    assert_eq!(narrowed["ok"], true);
    assert!(narrowed["data"]["visited"].as_u64().unwrap() <= 500);
    let empty = run(
        &mut computer,
        json!({"action":"find","window":w,"name":"absent"}),
    );
    assert_eq!(empty["error"]["code"], "LIMIT_EXCEEDED");
}
#[test]
fn no_op_check_and_uncertain_mutation_never_replay() {
    let (mut computer, world) = setup();
    add(&mut world.lock().unwrap(), "window", "box", "Box");
    world
        .lock()
        .unwrap()
        .nodes
        .get_mut("box")
        .unwrap()
        .states
        .insert("checked".into(), true);
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    let result = run(&mut computer, json!({"action":"check","ref":reference}));
    assert_eq!(result["data"]["already_satisfied"], true);
    assert_eq!(world.lock().unwrap().actions, 0);
    world.lock().unwrap().fail_after_dispatch = true;
    let result = run(&mut computer, json!({"action":"click","ref":reference}));
    assert_eq!(result["error"]["delivery"], "uncertain");
    assert_eq!(result["error"]["retry_safe"], false);
    assert_eq!(world.lock().unwrap().actions, 1);
    assert!(!computer.is_open());
}
#[test]
fn waits_obey_overall_deadline_without_publishing_empty_maps() {
    let (mut computer, _) = setup();
    let w = handle(&mut computer);
    let began = Instant::now();
    let result = run(
        &mut computer,
        json!({"action":"wait","window":w,"name":"absent","timeout_ms":20}),
    );
    assert_eq!(result["error"]["code"], "TIMEOUT");
    assert_eq!(
        result["error"]["details"],
        json!({"visited":1,"returned":0,"complete":true,"truncated":false,"reason":null})
    );
    assert!(began.elapsed() < Duration::from_millis(300));
    assert!(computer.snapshots.is_empty());
}
#[test]
fn wait_timeout_retains_the_last_incomplete_poll_without_publishing_refs() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "group", "Group");
        add(&mut world, "group", "child", "Child");
    }
    let w = handle(&mut computer);
    let result = run(
        &mut computer,
        json!({"action":"wait","window":w,"name":"absent","depth":1,"timeout_ms":20}),
    );
    assert_eq!(result["error"]["code"], "TIMEOUT");
    assert_eq!(
        result["error"]["details"],
        json!({"visited":2,"returned":0,"complete":false,"truncated":true,"reason":"depth_limit"})
    );
    assert!(result.get("data").is_none());
    assert!(computer.snapshots.is_empty());
}

#[test]
fn wait_ref_returns_the_node_once_its_value_changes_mid_wait() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "box", "Box");
        // three polls keep the old value: the deterministic stand-in for the
        // annex's ~120 ms change at the 40 ms poll cadence.
        world.flip_id = "box".into();
        world.flip_after = 3;
        world.flip_value = Some("ready".into());
    }
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    let result = run(
        &mut computer,
        json!({"action":"wait","ref":reference,"value":"ready","timeout_ms":2000}),
    );
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["value"], "ready");
    assert_eq!(result["data"]["role"], "button");
}

#[test]
fn wait_ref_surfaces_an_identity_change_immediately() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "box", "Box");
        // the ref's native object disappears after the first poll: the wait
        // must fail with STALE_REF, not re-match or restart the deadline.
        world.flip_id = "box".into();
        world.flip_after = 1;
        world.expire = true;
    }
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    let began = Instant::now();
    let result = run(
        &mut computer,
        json!({"action":"wait","ref":reference,"value":"ready","timeout_ms":5000}),
    );
    assert_eq!(result["error"]["code"], "STALE_REF");
    assert!(result.get("data").is_none());
    assert!(
        began.elapsed() < Duration::from_millis(1000),
        "wait dragged on"
    );
    // the failure is a stale ref, not a backend reset: the session survives.
    assert!(computer.is_open());
}

#[test]
fn wait_ref_deadline_spans_polls_and_describes_the_last_one() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "box", "Box");
        world.nodes.get_mut("box").unwrap().value = Some("ready".into());
    }
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    let began = Instant::now();
    let result = run(
        &mut computer,
        json!({"action":"wait","ref":reference,"value":"absent","state":"focused","timeout_ms":20}),
    );
    assert_eq!(result["error"]["code"], "TIMEOUT");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("absent")
    );
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("focused")
    );
    // the timeout reports the last poll's observation, not the interval and
    // not permanent absence.
    let message = result["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("last poll") && message.contains("value: ready"),
        "{result}"
    );
    assert!(began.elapsed() < Duration::from_millis(300));
    assert!(result.get("data").is_none());
}

#[test]
fn wait_ref_cancellation_between_polls_stops_without_a_further_poll() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "box", "Box");
    }
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    // cancel during the first poll's node read, so the between-polls pause
    // observes the cancellation before any further poll begins.
    let before = world.lock().unwrap().reads;
    world.lock().unwrap().cancel_reads = before + 2;
    let began = Instant::now();
    let result = run(
        &mut computer,
        json!({"action":"wait","ref":reference,"value":"absent","timeout_ms":5000}),
    );
    assert_eq!(result["error"]["code"], "CANCELLED");
    // exactly one poll: the window read plus the node read, with no pause.
    assert_eq!(world.lock().unwrap().reads - before, 2);
    assert!(began.elapsed() < Duration::from_millis(300));
}

#[test]
fn wait_ref_first_poll_satisfied_returns_without_further_polls() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "box", "Box");
        world.nodes.get_mut("box").unwrap().value = Some("ready".into());
    }
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    let before = world.lock().unwrap().reads;
    let began = Instant::now();
    let result = run(
        &mut computer,
        json!({"action":"wait","ref":reference,"value":"ready","timeout_ms":1000}),
    );
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["value"], "ready");
    // exactly one poll: the window read plus the node read, with no pause.
    assert_eq!(world.lock().unwrap().reads - before, 2);
    assert!(began.elapsed() < Duration::from_millis(300));
}

#[test]
fn wait_ref_value_predicate_never_matches_an_omitted_value() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "box", "Box"); // the value stays omitted
    }
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    let began = Instant::now();
    let result = run(
        &mut computer,
        json!({"action":"wait","ref":reference,"value":"secret","timeout_ms":20}),
    );
    assert_eq!(result["error"]["code"], "TIMEOUT");
    assert!(began.elapsed() < Duration::from_millis(300));
    assert!(result.get("data").is_none());
}

#[test]
fn wait_ref_state_predicate_applies_mid_wait() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "box", "Box");
        world.flip_id = "box".into();
        world.flip_after = 1;
        world.flip_state = Some(("focused", true));
    }
    let w = handle(&mut computer);
    let snap = run(&mut computer, json!({"action":"snapshot","window":w}));
    let reference = snap["data"]["nodes"][1]["ref"].clone();
    let result = run(
        &mut computer,
        json!({"action":"wait","ref":reference,"state":"focused","timeout_ms":2000}),
    );
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["states"]["focused"], true);
}

#[test]
fn wait_takes_a_ref_or_the_search_fields_not_both() {
    let reference = "@0123456789abcdef0123456789abcdef:0";
    assert!(
        Request::parse(&json!({"action":"wait","ref":reference,"value":"ready","match":"contains","state":"focused","timeout_ms":100})).is_ok()
    );
    for (extra, value) in [
        ("name", json!("Box")),
        ("role", json!("button")),
        ("window", json!("w1")),
        ("root", json!("@aaaabbbb:0")),
        ("depth", json!(4)),
        ("max_nodes", json!(50)),
        ("projection", json!("compact")),
    ] {
        let mut args = json!({"action":"wait","ref":reference});
        args.as_object_mut().unwrap().insert(extra.into(), value);
        let error = Request::parse(&args).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGS", "{extra}");
    }
    // the search form keeps its own requirements.
    assert!(Request::parse(&json!({"action":"wait","window":"w1","name":"Box"})).is_ok());
    let error =
        Request::parse(&json!({"action":"wait","window":"w1","name":"Box","value":"ready"}))
            .unwrap_err();
    assert_eq!(error.code, "INVALID_ARGS");
    assert!(
        Request::parse(&json!({"action":"wait","window":"w1","role":"button","state":"enabled"}))
            .is_ok()
    );
    // value and state are both optional on the ref form.
    assert!(Request::parse(&json!({"action":"wait","ref":reference,"timeout_ms":100})).is_ok());
}

#[test]
fn wait_value_takes_at_most_512_bytes_like_name() {
    let reference = "@0123456789abcdef0123456789abcdef:0";
    let long = "x".repeat(513);
    let error = Request::parse(&json!({"action":"wait","ref":reference,"value":long})).unwrap_err();
    assert_eq!(error.code, "INVALID_ARGS");
    let fits = "x".repeat(512);
    assert!(Request::parse(&json!({"action":"wait","ref":reference,"value":fits})).is_ok());
    // an empty value is indistinguishable from an omitted predicate.
    let error = Request::parse(&json!({"action":"wait","ref":reference,"value":""})).unwrap_err();
    assert_eq!(error.code, "INVALID_ARGS");
}

#[test]
fn cancelled_search_before_traversal_does_not_invent_details() {
    let (mut computer, _) = setup();
    let w = handle(&mut computer);
    let request = Request::parse(&json!({"action":"find","window":w,"name":"absent"})).unwrap();
    let cancel = AtomicBool::new(true);
    let result = computer.execute(
        &request,
        &Context {
            cancelled: &cancel,
            deadline: request.deadline(),
        },
    );
    let envelope: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(envelope["error"]["code"], "CANCELLED");
    assert!(envelope["error"].get("details").is_none());
    assert!(computer.snapshots.is_empty());
}

#[cfg(unix)]
#[test]
fn failed_launcher_preserves_status_and_uncertain_delivery() {
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", "exit 7"]);
    let cancel = AtomicBool::new(false);
    let error = super::launcher::run(
        command,
        &Context {
            cancelled: &cancel,
            deadline: Instant::now() + Duration::from_secs(1),
        },
    )
    .unwrap_err();
    assert_eq!(error.delivery, "uncertain");
    assert!(error.message.contains("exit status: 7"), "{error}");
}

#[cfg(unix)]
#[test]
fn native_worker_timeout_is_bounded_and_uncertain_after_send() {
    let _processes = crate::PROCESS_TESTS.lock().unwrap();
    let mut pipe = super::transport::Pipe::default();
    let cancel = AtomicBool::new(false);
    let began = Instant::now();
    let result = pipe.call(
        std::path::Path::new("/bin/sh"),
        &["-c", "exec sleep 5"],
        "act",
        &json!({}),
        &Context {
            cancelled: &cancel,
            deadline: began + Duration::from_millis(30),
        },
        true,
    );
    let error = result.unwrap_err();
    assert_eq!(error.code, "TIMEOUT");
    assert_eq!(error.delivery, "uncertain");
    assert!(error.reset);
    assert!(began.elapsed() < Duration::from_millis(500));
}

#[test]
fn native_focus_guard_failure_is_not_delivered_and_retry_safe() {
    let _processes = crate::PROCESS_TESTS.lock().unwrap();
    let mut pipe = super::transport::Pipe::default();
    let cancel = AtomicBool::new(false);
    let result = pipe.call(
        std::path::Path::new("/bin/sh"),
        &[
            "-c",
            "IFS= read -r line; printf '%s\\n' '{\"error\":{\"code\":\"ACTION_FAILED\",\"message\":\"target window is not focused; retry only after re-verifying focus\",\"dispatched\":false}}'",
        ],
        "prepare_input",
        &json!({"action":"press","key":"Cmd+Q","window":"w"}),
        &Context {
            cancelled: &cancel,
            deadline: Instant::now() + Duration::from_secs(3),
        },
        false,
    );
    let error = result.unwrap_err();
    assert_eq!(error.code, "ACTION_FAILED");
    assert_eq!(error.delivery, "not_delivered");
    let envelope = super::failure(Some("press"), &error);
    let body: serde_json::Value = serde_json::from_str(&envelope.text).unwrap();
    assert_eq!(body["error"]["code"], "ACTION_FAILED");
    assert_eq!(body["error"]["delivery"], "not_delivered");
    assert_eq!(body["error"]["retry_safe"], true);
    assert_eq!(
        body["error"]["message"],
        "target window is not focused; retry only after re-verifying focus"
    );
}

#[test]
fn parent_input_cleanup_survives_native_timeout_without_replay() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let events = crate::input::key_inputs("Cmd+A").unwrap();
    let mut posts = Vec::new();
    let mut releases = Vec::new();
    let result = super::sequence::deliver(events, &cx, |input, cleanup, _| {
        if cleanup {
            releases.push(input.clone());
            Ok(())
        } else {
            posts.push(input.clone());
            if posts.len() == 2 {
                Err(
                    Failure::new("TIMEOUT", "helper died after possible key down")
                        .uncertain()
                        .reset(),
                )
            } else {
                Ok(())
            }
        }
    });
    let error = result.unwrap_err();
    assert_eq!(error.delivery, "uncertain");
    assert!(error.reset);
    assert_eq!(posts.len(), 2);
    assert_eq!(releases.len(), 2);
    assert_eq!(releases[0].kind, "key_up");
    assert_eq!(releases[1].kind, "key_up");
    assert_eq!(releases[1].flags, 0);
}
#[test]
fn physical_text_cleanup_never_reposts_the_payload() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let events = crate::input::text_inputs("private😀");
    let mut released = Vec::new();
    let result = super::sequence::deliver(events, &cx, |input, cleanup, _| {
        if cleanup {
            released.push(input.clone());
            Ok(())
        } else {
            Err(Failure::new("TIMEOUT", "lost post reply").uncertain())
        }
    });
    assert_eq!(result.unwrap_err().delivery, "uncertain");
    assert_eq!(released.len(), 1);
    assert_eq!(released[0].kind, "text_up");
    assert_eq!(released[0].text, "");
}

#[test]
fn cleanup_continues_after_one_release_failure() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = 0;
    let mut releases = Vec::new();
    let result = super::sequence::deliver(
        crate::input::key_inputs("Cmd+A").unwrap(),
        &cx,
        |input, cleanup, _| {
            if cleanup {
                releases.push(input.key);
                if releases.len() == 1 {
                    Err(Failure::new("ACTION_FAILED", "one release failed").uncertain())
                } else {
                    Ok(())
                }
            } else {
                posts += 1;
                if posts == 2 {
                    Err(Failure::new("TIMEOUT", "down reply lost").uncertain())
                } else {
                    Ok(())
                }
            }
        },
    );
    assert_eq!(result.unwrap_err().delivery, "uncertain");
    assert_eq!(releases, vec![0, 55]);
}

#[test]
fn cancelled_chord_releases_held_input_with_a_fresh_cleanup_context() {
    // the interrupt lands after the first posted event of a multi-event
    // chord. cleanup must run anyway, from a fresh uncancelled context, and
    // a release that fails escalates to uncertain + reset once posts landed:
    // a refactor that skips cleanup when the outer context is cancelled, or
    // reuses its flag for the release, regresses here.
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = 0;
    let mut releases: Vec<crate::Input> = Vec::new();
    let mut cleanup_cancelled = false;
    let error = super::sequence::deliver(
        crate::input::key_inputs("Cmd+Shift+A").unwrap(),
        &cx,
        |input, cleanup, cleanup_cx| {
            if cleanup {
                cleanup_cancelled |= cleanup_cx.cancelled.load(Ordering::Acquire);
                releases.push(input.clone());
                Err(Failure::new("TIMEOUT", "release reply lost").uncertain())
            } else {
                posts += 1;
                if posts == 1 {
                    cancel.store(true, Ordering::Release);
                }
                Ok(())
            }
        },
    )
    .unwrap_err();
    assert_eq!(posts, 1, "the interrupt lands before the second post");
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].kind, "key_up");
    assert_eq!(releases[0].key, 55);
    assert_eq!(releases[0].flags, 0);
    assert_eq!(releases[0].text, "");
    assert!(!cleanup_cancelled);
    assert_eq!(error.code, "ACTION_FAILED");
    assert_eq!(error.delivery, "uncertain");
    assert!(error.reset);
    assert_eq!(error.posts, Some(1));
    assert!(error.message.contains("CANCELLED"), "{error}");
    assert!(error.message.contains("1 input releases failed"), "{error}");
    assert!(error.message.contains("held state uncertain"), "{error}");
}

#[test]
fn cancelled_drag_releases_the_held_button_at_the_anchor() {
    // a drag interrupted after its button went down (and no up ever posted)
    // still releases the button, from a fresh uncancelled cleanup context,
    // at the anchor: no waypoint landed, so the last confirmed position is
    // the down point. the confirmed release keeps the envelope uncertain
    // with the post count and without a reset.
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = 0;
    let mut releases: Vec<crate::Input> = Vec::new();
    let mut cleanup_cancelled = false;
    let error = super::sequence::deliver(drag_events(), &cx, |input, cleanup, cleanup_cx| {
        if cleanup {
            cleanup_cancelled |= cleanup_cx.cancelled.load(Ordering::Acquire);
            releases.push(input.clone());
            Ok(())
        } else {
            posts += 1;
            if posts == 2 {
                cancel.store(true, Ordering::Release);
            }
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(
        posts, 2,
        "move and down landed; the interrupt stops the drag"
    );
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].kind, "up");
    assert_eq!(releases[0].point, crate::Point { x: 10.0, y: 10.0 });
    assert_eq!(releases[0].text, "");
    assert!(!cleanup_cancelled);
    assert_eq!(error.code, "CANCELLED");
    assert_eq!(error.delivery, "uncertain");
    assert_eq!(error.posts, Some(2));
    assert!(!error.reset);
    assert!(!error.message.contains("guarded drop rejected"), "{error}");
}

#[test]
fn close_waits_for_the_in_flight_chord_and_drops_the_backend() {
    // ComputerTools wraps the computer in a mutex: an in-flight chord keeps
    // close() waiting until the execute returns, and only then drops the
    // backend. a refactor that dropped the backend mid-delivery, or skipped
    // the ledger cleanup because the outer context was cancelled, regresses
    // here: the held cmd key must be released before close() acquires the
    // mutex, and the backend must still be open after the chord returns.
    let (computer, world) = setup();
    world.lock().unwrap().chord_block = true;
    let computer = Arc::new(Mutex::new(computer));
    let cancelled = Arc::new(AtomicBool::new(false));
    // set under the tool mutex, so the next holder reads whether the chord
    // returned before it. a time stamped after the unlock says nothing: the
    // scheduler can run close() between the unlock and the stamp.
    let returned = Arc::new(AtomicBool::new(false));
    let worker = {
        let computer = Arc::clone(&computer);
        let cancelled = Arc::clone(&cancelled);
        let returned = Arc::clone(&returned);
        std::thread::spawn(move || {
            let request = Request::parse(&json!({"action":"press","key":"Cmd+Shift+A"})).unwrap();
            let cx = Context {
                cancelled: &cancelled,
                deadline: request.deadline(),
            };
            let mut computer = computer.lock().unwrap();
            let observation = computer.execute(&request, &cx);
            // the chord's CANCELLED failure must not drop the backend:
            // only the later close() does.
            assert!(computer.is_open(), "the chord dropped the backend");
            returned.store(true, Ordering::Release);
            observation
        })
    };
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let state = world.lock().unwrap();
        if state.blocked && state.posts == 2 {
            break;
        }
        drop(state);
        assert!(
            Instant::now() < until,
            "the chord's second post never blocked"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // the in-flight chord holds the tool mutex: close() must wait for it.
    assert!(matches!(
        computer.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    ));
    // only the cancel ends the blocked post, so close() is asked for while
    // the chord is in flight.
    assert!(
        !returned.load(Ordering::Acquire),
        "the chord returned before its cancel"
    );
    cancelled.store(true, Ordering::Release);
    {
        let mut computer = computer.lock().unwrap();
        assert!(
            returned.load(Ordering::Acquire),
            "close() acquired the mutex before the chord returned"
        );
        // read out first: a failure under the world lock would poison it
        // for the backend's drop.
        let (released, dropped) = {
            let world = world.lock().unwrap();
            (world.released.clone(), world.dropped)
        };
        assert_eq!(
            released,
            vec![55],
            "the held cmd key-up release ran before close() acquired the mutex"
        );
        assert_eq!(dropped, 0, "the backend was dropped before close()");
        computer.close();
    }
    let observation = worker.join().unwrap();
    let envelope: Value = serde_json::from_str(&observation.text).unwrap();
    assert_eq!(envelope["error"]["code"], "CANCELLED");
    assert_eq!(envelope["error"]["delivery"], "uncertain");
    assert_eq!(envelope["error"]["posts_delivered"], 1);
    let world = world.lock().unwrap();
    assert_eq!(world.posts, 2, "one post landed, one was interrupted");
    assert_eq!(world.released, vec![55], "the release ran exactly once");
    assert_eq!(world.dropped, 1, "close() dropped the backend exactly once");
    assert!(!computer.lock().unwrap().is_open());
}

fn pointer_input(kind: &str, x: f64, y: f64) -> crate::Input {
    crate::Input {
        kind: kind.into(),
        point: crate::Point { x, y },
        ..crate::Input::default()
    }
}

fn drag_events() -> Vec<crate::Input> {
    vec![
        pointer_input("move", 10.0, 10.0),
        pointer_input("down", 10.0, 10.0),
        pointer_input("drag", 20.0, 20.0),
        pointer_input("drag", 40.0, 50.0),
        pointer_input("up", 60.0, 70.0),
    ]
}

#[test]
fn drag_waypoints_advance_the_cleanup_point_on_delivery() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut releases = Vec::new();
    let error = super::sequence::deliver(drag_events(), &cx, |input, cleanup, _| {
        if cleanup {
            releases.push(input.clone());
            Ok(())
        } else if input.kind == "up" {
            // the drop itself may have landed; it is a drop, not a waypoint.
            Err(Failure::new("TIMEOUT", "drop reply lost").uncertain())
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error.delivery, "uncertain");
    assert_eq!(error.posts, Some(4));
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].kind, "up");
    // the last delivered waypoint, not the anchor and not the drop point.
    assert_eq!(releases[0].point, crate::Point { x: 40.0, y: 50.0 });
}

#[test]
fn drag_waypoints_advance_the_cleanup_point_when_a_move_may_have_landed() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut releases = Vec::new();
    let error = super::sequence::deliver(
        vec![
            pointer_input("move", 10.0, 10.0),
            pointer_input("down", 10.0, 10.0),
            pointer_input("drag", 40.0, 50.0),
        ],
        &cx,
        |input, cleanup, _| {
            if cleanup {
                releases.push(input.clone());
                Ok(())
            } else if input.kind == "drag" {
                Err(Failure::new("TIMEOUT", "waypoint reply lost").uncertain())
            } else {
                Ok(())
            }
        },
    )
    .unwrap_err();
    assert_eq!(error.delivery, "uncertain");
    assert_eq!(error.posts, Some(2));
    assert_eq!(releases.len(), 1);
    // the possibly-landed waypoint, not the previous confirmed position.
    assert_eq!(releases[0].point, crate::Point { x: 40.0, y: 50.0 });
}

#[test]
fn drag_keeps_dispatching_after_a_waypoint_that_never_landed() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut rejected = 0;
    let mut drags = 0;
    let result = super::sequence::deliver(drag_events(), &cx, |input, cleanup, _| {
        if cleanup {
            return Ok(());
        }
        if input.kind == "drag" {
            drags += 1;
            if drags == 1 {
                rejected += 1;
                return Err(Failure::new(
                    "STALE_REF",
                    "waypoint rejected before dispatch",
                ));
            }
        }
        Ok(())
    });
    let envelope = result.unwrap();
    assert_eq!(rejected, 1);
    assert_eq!(envelope["delivery"], "delivered_unverified");
    assert_eq!(envelope["retry_safe"], false);
    // move, down, the second drag, and the up; the rejected waypoint is absent.
    assert_eq!(envelope["posts_delivered"], 4);
    assert_eq!(envelope["cleanup"], "complete");
    // the skipped waypoint is visible so the caller can weigh the drop's path.
    assert_eq!(envelope["skipped_waypoints"], 1);
}

#[test]
fn drag_waypoints_do_not_advance_the_cleanup_point_when_rejected() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut releases = Vec::new();
    let mut drags = 0;
    let error = super::sequence::deliver(drag_events(), &cx, |input, cleanup, _| {
        if cleanup {
            releases.push(input.clone());
            return Ok(());
        }
        if input.kind == "drag" {
            drags += 1;
            if drags == 2 {
                return Err(Failure::new(
                    "STALE_REF",
                    "waypoint rejected before dispatch",
                ));
            }
        }
        if input.kind == "up" {
            return Err(Failure::new("TIMEOUT", "drop reply lost").uncertain());
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error.delivery, "uncertain");
    assert_eq!(error.posts, Some(3));
    assert_eq!(releases.len(), 1);
    // the last confirmed waypoint; the rejected waypoint and the drop never count.
    assert_eq!(releases[0].point, crate::Point { x: 20.0, y: 20.0 });
}

#[test]
fn a_rejected_click_up_is_not_a_guarded_drop() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut releases = Vec::new();
    let error = super::sequence::deliver(
        vec![
            pointer_input("move", 10.0, 10.0),
            pointer_input("down", 10.0, 10.0),
            pointer_input("up", 10.0, 10.0),
        ],
        &cx,
        |input, cleanup, _| {
            if cleanup {
                releases.push(input.clone());
                Ok(())
            } else if input.kind == "up" {
                Err(Failure::new(
                    "STALE_REF",
                    "input point no longer belongs to target window",
                ))
            } else {
                Ok(())
            }
        },
    )
    .unwrap_err();
    assert_eq!(error.delivery, "uncertain");
    assert_eq!(error.posts, Some(2));
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].kind, "up");
    // a click has no waypoints: the rejected up is the plain rejection, not a
    // drag cancel, so the anchor-snap message must not claim one.
    assert!(!error.message.contains("guarded drop rejected"), "{error}");
}

/// drives the recovery composer with canned pipe replies and records the
/// posted releases, mirroring how the ledger tests drive `deliver()`.
fn recovery(
    cx: &Context<'_>,
    replies: &[Value],
    parse: impl Fn(&Value) -> Result<super::recovery::HeldProbe>,
    posts: &mut Vec<crate::Input>,
) -> Result<serde_json::Value> {
    let mut sent = 0usize;
    super::recovery::recover(
        cx,
        |op, data, mutation| {
            assert_eq!(mutation, op == "release_event");
            if op == "held" {
                let reply = replies.get(sent).ok_or_else(|| {
                    Failure::new("INTERNAL", "test ran out of canned probe replies")
                })?;
                sent += 1;
                return Ok(reply.clone());
            }
            posts.push(serde_json::from_value(data["input"].clone()).unwrap());
            Ok(json!({"delivery":"delivered_unverified","retry_safe":false}))
        },
        parse,
    )
}

#[test]
fn release_input_posts_one_cleanup_pass_for_the_reported_controls() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let envelope = recovery(
        &cx,
        &[
            json!({"modifiers":["cmd"],"buttons":[1],"keys":[],"pointer":{"x":5.0,"y":6.0}}),
            json!({"modifiers":[],"buttons":[],"keys":[],"pointer":{"x":5.0,"y":6.0}}),
        ],
        super::recovery::macos_probe,
        &mut posts,
    )
    .unwrap();
    assert_eq!(posts.len(), 2);
    // one cleanup pass: the reported modifier first, then the reported button.
    assert_eq!(posts[0].kind, "key_up");
    assert_eq!(posts[0].key, 55);
    assert_eq!(posts[0].flags, 0);
    assert_eq!(posts[1].kind, "up");
    assert_eq!(posts[1].button, 1);
    // releases land at the probe's pointer position, not at a fabricated point.
    assert_eq!(posts[1].point, crate::Point { x: 5.0, y: 6.0 });
    assert_eq!(envelope["delivery"], "delivered_unverified");
    assert_eq!(envelope["retry_safe"], false);
    assert_eq!(envelope["released"], json!(["cmd", "button 1"]));
    assert_eq!(envelope["posts_delivered"], 2);
    assert_eq!(envelope["cleanup"], "complete");
}

#[test]
fn release_input_reports_uncertain_when_input_stays_held_after_the_re_probe() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let held = json!({"modifiers":["cmd"],"buttons":[1],"keys":[],"pointer":{"x":0.0,"y":0.0}});
    let error = recovery(
        &cx,
        &[held.clone(), held],
        super::recovery::macos_probe,
        &mut posts,
    )
    .unwrap_err();
    assert_eq!(error.code, "ACTION_FAILED");
    assert_eq!(error.delivery, "uncertain");
    assert!(error.reset);
    assert_eq!(error.posts, Some(2));
    assert!(
        error.message.contains("input still held after 2 releases")
            && error.message.contains("cmd")
            && error.message.contains("button 1"),
        "{error}"
    );
}

#[test]
fn release_input_on_a_clean_probe_reports_already_released_without_posts() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let clean = json!({"modifiers":[],"buttons":[],"keys":[],"pointer":{"x":0.0,"y":0.0}});
    let envelope = recovery(&cx, &[clean], super::recovery::macos_probe, &mut posts).unwrap();
    assert_eq!(posts.len(), 0);
    assert_eq!(envelope["delivery"], "not_delivered");
    assert_eq!(envelope["retry_safe"], true);
    assert_eq!(envelope["already_released"], true);
}

#[test]
fn release_input_caps_releases_at_forty_and_re_probes_once() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let held = json!({"modifiers":[],"buttons":[],"keys":(0..41).collect::<Vec<_>>(),"pointer":{"x":0.0,"y":0.0}});
    let remaining = json!({"modifiers":[],"buttons":[],"keys":[40],"pointer":{"x":0.0,"y":0.0}});
    let error = recovery(
        &cx,
        &[held, remaining],
        super::recovery::macos_probe,
        &mut posts,
    )
    .unwrap_err();
    // the bound stops the pass; the single re-probe reports the residue.
    assert_eq!(posts.len(), 40);
    assert_eq!(error.code, "ACTION_FAILED");
    assert_eq!(error.delivery, "uncertain");
    assert!(error.reset);
    assert_eq!(error.posts, Some(40));
    assert!(error.message.contains("key 40"), "{error}");
}

#[test]
fn release_input_reports_unreleasable_keys_without_failing_the_pass() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let envelope = recovery(
        &cx,
        &[
            json!({"modifiers":["shift"],"modifier_keys":[50],"buttons":[1],"unmatched_bits":[],"keys":[38],"pointer":{"x":1.0,"y":2.0}}),
            json!({"modifiers":[],"modifier_keys":[],"buttons":[],"unmatched_bits":[],"keys":[38],"pointer":{"x":1.0,"y":2.0}}),
        ],
        super::recovery::linux_probe,
        &mut posts,
    )
    .unwrap();
    // linux releases the modifier and the button; the held key is conservative
    // v1: reported, never released, and the re-probe does not count it as a
    // failure.
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0].kind, "key_up");
    assert_eq!(posts[0].key, 50);
    assert_eq!(posts[1].kind, "up");
    assert_eq!(posts[1].button, 1);
    assert_eq!(envelope["released"], json!(["shift", "button 1"]));
    assert_eq!(envelope["posts_delivered"], 2);
    assert_eq!(envelope["unreleased"], json!(["key 38"]));
    assert_eq!(envelope["cleanup"], "complete");
}

#[test]
fn release_input_with_nothing_releasable_posts_nothing() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let envelope = recovery(
        &cx,
        &[json!({"modifiers":[],"modifier_keys":[],"buttons":[],"unmatched_bits":[],"keys":[38],"pointer":{"x":0.0,"y":0.0}})],
        super::recovery::linux_probe,
        &mut posts,
    )
    .unwrap();
    assert_eq!(posts.len(), 0);
    assert_eq!(envelope["delivery"], "not_delivered");
    assert_eq!(envelope["retry_safe"], true);
    assert_eq!(envelope["unreleased"], json!(["key 38"]));
    assert!(envelope.get("already_released").is_none());
}

#[test]
fn an_unmatched_probe_bit_fails_instead_of_reading_as_a_clean_desktop() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    // reported keys alone are an accepted residual, but a mask bit no control
    // accounts for is unmatched state: it must fail with still-held semantics
    // even though nothing was posted and no release exists for it.
    let error = recovery(
        &cx,
        &[json!({"modifiers":[],"modifier_keys":[],"buttons":[],"unmatched_bits":[0],"keys":[38],"pointer":{"x":0.0,"y":0.0}})],
        super::recovery::linux_probe,
        &mut posts,
    )
    .unwrap_err();
    assert_eq!(error.code, "ACTION_FAILED");
    assert_eq!(error.delivery, "uncertain");
    assert!(error.reset);
    assert_eq!(error.posts, None);
    assert!(error.message.contains("mask bit 0"), "{error}");
    assert_eq!(posts.len(), 0);
}

#[test]
fn a_mask_bit_left_after_the_pass_is_still_held_not_a_complete_cleanup() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    // button 1 is released, but the unmatched mask bit survives the pass: the
    // re-probe must fail the call instead of reporting cleanup complete.
    let error = recovery(
        &cx,
        &[
            json!({"modifiers":[],"modifier_keys":[],"buttons":[1],"unmatched_bits":[14],"keys":[],"pointer":{"x":0.0,"y":0.0}}),
            json!({"modifiers":[],"modifier_keys":[],"buttons":[],"unmatched_bits":[14],"keys":[],"pointer":{"x":0.0,"y":0.0}}),
        ],
        super::recovery::linux_probe,
        &mut posts,
    )
    .unwrap_err();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].kind, "up");
    assert_eq!(posts[0].button, 1);
    assert_eq!(error.code, "ACTION_FAILED");
    assert_eq!(error.delivery, "uncertain");
    assert!(error.reset);
    assert_eq!(error.posts, Some(1));
    assert!(error.message.contains("mask bit 14"), "{error}");
}

#[test]
fn an_unmatched_bit_that_clears_does_not_block_a_complete_cleanup() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let envelope = recovery(
        &cx,
        &[
            json!({"modifiers":[],"modifier_keys":[],"buttons":[1],"unmatched_bits":[14],"keys":[],"pointer":{"x":0.0,"y":0.0}}),
            json!({"modifiers":[],"modifier_keys":[],"buttons":[],"unmatched_bits":[],"keys":[],"pointer":{"x":0.0,"y":0.0}}),
        ],
        super::recovery::linux_probe,
        &mut posts,
    )
    .unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(envelope["released"], json!(["button 1"]));
    assert_eq!(envelope["posts_delivered"], 1);
    assert_eq!(envelope["cleanup"], "complete");
    assert!(envelope.get("unreleased").is_none());
}

#[test]
fn a_malformed_probe_reply_fails_instead_of_reporting_a_clean_desktop() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let error = recovery(&cx, &[json!({})], super::recovery::macos_probe, &mut posts).unwrap_err();
    // a reply missing its lists must never read as an already-clean desktop.
    assert_eq!(error.code, "INTERNAL");
    assert_eq!(error.delivery, "not_delivered");
    assert_eq!(posts.len(), 0);
}

#[test]
fn a_lost_re_probe_after_confirmed_releases_stays_uncertain_with_the_post_count() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    // one canned reply only: the re-probe's reply is lost, like a helper that
    // died between the release and the verification.
    let error = recovery(
        &cx,
        &[json!({"modifiers":["cmd"],"buttons":[],"keys":[],"pointer":{"x":0.0,"y":0.0}})],
        super::recovery::macos_probe,
        &mut posts,
    )
    .unwrap_err();
    // the release was confirmed; the lost verification is uncertain, and the
    // envelope keeps the confirmed post count.
    assert_eq!(error.delivery, "uncertain");
    assert_eq!(error.posts, Some(1));
    assert_eq!(posts.len(), 1);
}

#[test]
fn release_input_dispatches_without_a_target_and_reports_the_envelope() {
    let (mut computer, world) = setup();
    world.lock().unwrap().held_controls = 2;
    let result = run(&mut computer, json!({"action":"release_input"}));
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["delivery"], "delivered_unverified");
    assert_eq!(result["data"]["retry_safe"], false);
    assert_eq!(result["data"]["posts_delivered"], 2);
    assert_eq!(result["data"]["released"], json!(["key 0", "key 1"]));
    assert_eq!(result["data"]["cleanup"], "complete");
    // the pass released exactly what the probe reported, in one pass.
    assert_eq!(world.lock().unwrap().release_posts.len(), 2);
}

#[test]
fn a_still_held_re_probe_resets_the_computer() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        world.held_controls = 1;
        world.held_still = true;
    }
    let result = run(&mut computer, json!({"action":"release_input"}));
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["code"], "ACTION_FAILED");
    assert_eq!(result["error"]["delivery"], "uncertain");
    assert_eq!(result["error"]["retry_safe"], false);
    assert_eq!(result["error"]["posts_delivered"], 1);
    assert!(!computer.is_open());
}

#[test]
fn an_unreachable_helper_leaves_release_input_uncertain_and_reset() {
    let (mut computer, world) = setup();
    world.lock().unwrap().release_unreachable = true;
    let result = run(&mut computer, json!({"action":"release_input"}));
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["delivery"], "uncertain");
    assert_eq!(result["error"]["retry_safe"], false);
    assert!(!computer.is_open());
}

#[test]
fn release_input_takes_no_fields_and_is_an_approving_mutation() {
    assert!(Request::parse(&json!({"action":"release_input"})).is_ok());
    let error = Request::parse(&json!({"action":"release_input","x":1})).unwrap_err();
    assert_eq!(error.code, "INVALID_ARGS");
    let request = Request::parse(&json!({"action":"release_input"})).unwrap();
    assert_eq!(
        request.effect().as_deref(),
        Some("computer release_input on the shared desktop")
    );
}

#[test]
fn a_rejected_final_up_cancels_the_drag_at_the_down_anchor() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut releases = Vec::new();
    let error = super::sequence::deliver(drag_events(), &cx, |input, cleanup, _| {
        if cleanup {
            releases.push(input.clone());
            Ok(())
        } else if input.kind == "up" {
            Err(Failure::new(
                "STALE_REF",
                "input point no longer belongs to target window",
            ))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error.delivery, "uncertain");
    assert_eq!(error.posts, Some(4));
    assert!(error.message.contains("guarded drop rejected"), "{error}");
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].kind, "up");
    // cancel-drag semantics: the anchor, never the last waypoint.
    assert_eq!(releases[0].point, crate::Point { x: 10.0, y: 10.0 });
}

#[test]
fn rejected_drop_cleanup_failure_stays_uncertain_and_resets() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let error = super::sequence::deliver(drag_events(), &cx, |input, cleanup, _| {
        if cleanup {
            Err(Failure::new("TIMEOUT", "cleanup release lost").uncertain())
        } else if input.kind == "up" {
            Err(Failure::new(
                "STALE_REF",
                "input point no longer belongs to target window",
            ))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error.code, "ACTION_FAILED");
    assert_eq!(error.delivery, "uncertain");
    assert!(error.reset);
    assert_eq!(error.posts, Some(4));
    assert!(
        error.message.contains("held state uncertain") && error.message.contains("STALE_REF"),
        "{error}"
    );
}

#[test]
fn an_interrupted_drop_timeout_releases_at_the_last_confirmed_waypoint() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut releases = Vec::new();
    let error = super::sequence::deliver(drag_events(), &cx, |input, cleanup, _| {
        if cleanup {
            releases.push(input.clone());
            Ok(())
        } else if input.kind == "up" {
            // a pre-send timeout proves nothing about the drop, so it is not a
            // guarded rejection: the release point stays at the last waypoint.
            Err(Failure::new("TIMEOUT", "drop reply lost"))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error.code, "TIMEOUT");
    assert_eq!(error.delivery, "uncertain");
    assert_eq!(error.posts, Some(4));
    assert!(!error.message.contains("guarded drop rejected"), "{error}");
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].kind, "up");
    // the last confirmed waypoint, never the down anchor.
    assert_eq!(releases[0].point, crate::Point { x: 40.0, y: 50.0 });
}

#[test]
fn a_not_delivered_down_posts_no_cleanup_release() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = Vec::new();
    let mut releases = Vec::new();
    let error = super::sequence::deliver(
        vec![
            pointer_input("down", 10.0, 10.0),
            pointer_input("drag", 40.0, 50.0),
            pointer_input("up", 60.0, 70.0),
        ],
        &cx,
        |input, cleanup, _| {
            if cleanup {
                releases.push(input.clone());
                Ok(())
            } else {
                posts.push(input.clone());
                Err(Failure::new(
                    "STALE_REF",
                    "input point no longer belongs to target window",
                ))
            }
        },
    )
    .unwrap_err();
    // the ledger pops the failed down, so nothing is held: zero delivered
    // posts, no cleanup release, and the envelope stays a plain rejection.
    assert_eq!(error.delivery, "not_delivered");
    assert_eq!(error.posts, None);
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].kind, "down");
    assert!(releases.is_empty());
}

#[test]
fn drag_rejects_changed_window_geometry_before_input() {
    let (mut computer, world) = setup();
    world
        .lock()
        .unwrap()
        .nodes
        .get_mut("window")
        .unwrap()
        .bounds = crate::Rect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };
    let w = handle(&mut computer);
    world
        .lock()
        .unwrap()
        .nodes
        .get_mut("window")
        .unwrap()
        .bounds = crate::Rect {
        x: 5.0,
        y: 5.0,
        width: 100.0,
        height: 100.0,
    };
    let result = run(
        &mut computer,
        json!({"action":"physical_drag","window":w,"space":"window","points":[{"x":10,"y":10},{"x":40,"y":40}]}),
    );
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["code"], "STALE_REF");
    assert_eq!(result["error"]["delivery"], "not_delivered");
    assert_eq!(result["error"]["retry_safe"], true);
    assert_eq!(world.lock().unwrap().actions, 0);
}

#[test]
fn physical_drag_reaches_the_backend_when_geometry_matches() {
    let (mut computer, world) = setup();
    world
        .lock()
        .unwrap()
        .nodes
        .get_mut("window")
        .unwrap()
        .bounds = crate::Rect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };
    let w = handle(&mut computer);
    let result = run(
        &mut computer,
        json!({"action":"physical_drag","window":w,"space":"window","points":[{"x":10,"y":10},{"x":40,"y":40}]}),
    );
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["delivery"], "delivered_unverified");
    // a drag with no skipped waypoints does not invent the field.
    assert_eq!(result["data"]["skipped_waypoints"], Value::Null);
}

#[test]
fn a_rejected_drop_envelope_serializes_its_post_count() {
    let (mut computer, world) = setup();
    world.lock().unwrap().reject_drop = true;
    let w = handle(&mut computer);
    let result = run(
        &mut computer,
        json!({"action":"physical_drag","window":w,"space":"window","points":[{"x":10,"y":10},{"x":40,"y":40}]}),
    );
    // the wire error body carries the ledger's confirmed post count too, not
    // only the success envelope.
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["delivery"], "uncertain");
    assert_eq!(result["error"]["posts_delivered"], 4);
    assert!(
        result["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("guarded drop rejected")),
        "{}",
        result["error"]["message"]
    );
}

#[test]
fn drag_request_validation_rejects_points_outside_the_contract() {
    let valid = json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":0,"y":0},{"x":10,"y":10}]});
    assert!(Request::parse(&valid).is_ok());
    let edge = json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":100_000,"y":-100_000},{"x":0,"y":0}]});
    assert!(Request::parse(&edge).is_ok());
    let too_many: Vec<_> = (0..17).map(|i| json!({"x":i,"y":i})).collect();
    let mut exactly_sixteen: Vec<_> = (0..16).map(|i| json!({"x":i,"y":i})).collect();
    exactly_sixteen[0] = json!({"x":-100_000,"y":100_000});
    for invalid in [
        json!({"action":"physical_drag","space":"window","window":"w","points":[]}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":0,"y":0}]}),
        json!({"action":"physical_drag","space":"window","window":"w","points":too_many}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":0,"y":0},{"x":0}]}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":0,"y":0},{"x":0,"y":0,"z":1}]}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":100_000.5,"y":0},{"x":0,"y":0}]}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":-100_000.5,"y":0},{"x":0,"y":0}]}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":"1","y":0},{"x":0,"y":0}]}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":0,"y":0},[0,1]]}),
        json!({"action":"physical_drag","space":"window","window":"w"}),
        json!({"action":"physical_drag","window":"w","points":[{"x":0,"y":0},{"x":1,"y":1}]}),
        json!({"action":"physical_drag","space":"screen","points":[{"x":0,"y":0},{"x":1,"y":1}]}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":0,"y":0},{"x":1,"y":1}],"unverified_drop":"yes"}),
        json!({"action":"physical_drag","space":"window","window":"w","points":[{"x":0,"y":0},{"x":1,"y":1}],"x":1}),
    ] {
        assert!(Request::parse(&invalid).is_err(), "{invalid}");
    }
    assert!(Request::parse(&json!({"action":"physical_drag","space":"window","window":"w","points":exactly_sixteen})).is_ok());
    // points and unverified_drop stay exclusive to physical_drag.
    for foreign in [
        json!({"action":"click","ref":"@a:0","points":[{"x":0,"y":0},{"x":1,"y":1}]}),
        json!({"action":"click","ref":"@a:0","unverified_drop":true}),
        json!({"action":"physical_click","space":"window","x":1,"y":1,"points":[{"x":0,"y":0},{"x":1,"y":1}]}),
        json!({"action":"physical_click","space":"window","x":1,"y":1,"unverified_drop":true}),
        json!({"action":"snapshot","window":"w","points":[{"x":0,"y":0},{"x":1,"y":1}]}),
    ] {
        assert!(Request::parse(&foreign).is_err(), "{foreign}");
    }
    // JSON cannot carry non-finite coordinates; an overflowing literal is rejected
    // by serde or by the +/-100000 rule.
    if let Ok(value) = serde_json::from_str::<Value>(
        r#"{"action":"physical_drag","space":"window","window":"w","points":[{"x":1e400,"y":0},{"x":0,"y":0}]}"#,
    ) {
        assert!(Request::parse(&value).is_err());
    }
}
#[test]
fn denied_child_does_not_hide_accessible_siblings() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "denied", "Denied");
        add(&mut world, "window", "later", "Later");
        world.deny_first_child = true;
    }
    let w = handle(&mut computer);
    let result = run(
        &mut computer,
        json!({"action":"find","window":w,"name":"Later"}),
    );
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["complete"], false);
    assert_eq!(result["data"]["returned"], 1);
}
#[cfg(unix)]
#[test]
fn native_protocol_accepts_the_maximum_retained_identity_set() {
    let _processes = crate::PROCESS_TESTS.lock().unwrap();
    let ids: Vec<_> = (0..4256)
        .map(|_| uuid::Uuid::new_v4().simple().to_string())
        .collect();
    let data = json!({"ids":ids});
    assert!(data.to_string().len() > 64 * 1024);
    assert!(data.to_string().len() < 256 * 1024);
    let mut pipe = super::transport::Pipe::default();
    let cancel = AtomicBool::new(false);
    let result = pipe
        .call(
            std::path::Path::new("/bin/sh"),
            &["-c", "IFS= read -r line; printf '%s\\n' '{\"data\":true}'"],
            "retain",
            &data,
            &Context {
                cancelled: &cancel,
                deadline: Instant::now() + Duration::from_secs(3),
            },
            false,
        )
        .unwrap();
    assert_eq!(result, true);
}

#[test]
fn inaccessible_children_consume_the_native_visit_budget() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        world.nodes.get_mut("window").unwrap().children = 100_000;
        world.deny_all_children = true;
    }
    let w = handle(&mut computer);
    let result = run(&mut computer, json!({"action":"snapshot","window":w}));
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["visited"], 500);
    assert_eq!(result["data"]["complete"], false);
    assert_eq!(world.lock().unwrap().child_reads, 499);
}
#[test]
fn interactive_observations_keep_narrowing_containers_and_skip_passive_labels() {
    let (mut computer, world) = setup();
    {
        let mut world = world.lock().unwrap();
        add(&mut world, "window", "group", "Group");
        world.nodes.get_mut("group").unwrap().actions.clear();
        add(&mut world, "group", "label", "Label");
        world.nodes.get_mut("label").unwrap().actions = vec!["scroll_into_view".into()];
        add(&mut world, "group", "button", "Target");
    }
    let w = handle(&mut computer);
    let result = run(
        &mut computer,
        json!({"action":"snapshot","window":w,"mode":"interactive"}),
    );
    let nodes = result["data"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 3);
    assert!(nodes.iter().any(|n| n["name"] == "Group"));
    assert!(nodes.iter().any(|n| n["name"] == "Target"));
    assert!(!nodes.iter().any(|n| n["name"] == "Label"));
    assert_eq!(result["data"]["visited"], 4);
}
#[cfg(unix)]
#[test]
fn cancelled_launcher_is_killed_and_reaped_without_an_orphan() {
    let _processes = crate::PROCESS_TESTS.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("launcher.pid");
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args([
            "-c",
            "printf '%s' $$ > \"$1\"; exec sleep 5",
            "owned-launcher",
        ])
        .arg(&pid_file);
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    let marker = pid_file.clone();
    let ready = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(10);
        while !marker.exists() {
            assert!(Instant::now() < end, "launcher did not start");
            std::thread::sleep(Duration::from_millis(2));
        }
        let began = Instant::now();
        signal.store(true, std::sync::atomic::Ordering::Release);
        began
    });
    let result = super::launcher::run(
        command,
        &Context {
            cancelled: &cancel,
            deadline: Instant::now() + Duration::from_secs(10),
        },
    )
    .unwrap_err();
    let cancelled_at = ready.join().unwrap();
    assert_eq!(result.code, "CANCELLED");
    assert_eq!(result.delivery, "uncertain");
    assert!(cancelled_at.elapsed() < Duration::from_millis(750));
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", "kill -0 \"$1\" 2>/dev/null", "owned-launcher", &pid])
        .status()
        .unwrap();
    assert!(!status.success(), "owned transient launcher remains alive");
}

#[test]
fn a_stalled_release_preserves_time_for_later_modifiers() {
    let cancel = AtomicBool::new(false);
    let cx = Context {
        cancelled: &cancel,
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let mut posts = 0;
    let mut cleanup_attempts = 0;
    let mut released = Vec::new();
    let began = Instant::now();
    let result = super::sequence::deliver(
        crate::input::key_inputs("Cmd+A").unwrap(),
        &cx,
        |input, cleanup, cx| {
            if !cleanup {
                posts += 1;
                return if posts == 2 {
                    Err(Failure::new("TIMEOUT", "key down reply lost").uncertain())
                } else {
                    Ok(())
                };
            }
            cleanup_attempts += 1;
            if cleanup_attempts == 1 {
                std::thread::sleep(
                    cx.deadline.saturating_duration_since(Instant::now())
                        + Duration::from_millis(1),
                );
                return Err(Failure::new("TIMEOUT", "release reply stalled").uncertain());
            }
            cx.check()?;
            released.push(input.key);
            Ok(())
        },
    );
    assert_eq!(result.unwrap_err().delivery, "uncertain");
    assert_eq!(cleanup_attempts, 2);
    assert_eq!(released, vec![55]);
    assert!(began.elapsed() < Duration::from_secs(2));
}
