//! Real journal replay through Desk's offscreen Metal presenter.
use super::offscreen::Window;
use crate::{
    app::Setup,
    staged,
    staged_feed::{self, Journal},
    timeline::Mode,
};
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
use ev_ui::Role;
use serde_json::json;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

fn open(journal: &str) -> Window {
    let (source, key) = staged::single(
        staged::read(journal),
        "Profiler replay",
        ev_live::SessionStatus::Idle,
    );
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![key];
    setup.clock = crate::showcase::clock();
    let mut window = Window::new(setup, 1200, 800, false);
    window.desk().open_timeline_view();
    window.desk().shown_timeline_mut().expect("timeline").mode = Mode::Graph;
    window
}

fn locate(window: &Window, label: &str) -> Option<(f32, f32)> {
    let geometry = window.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.role() == Role::Button && n.label().contains(label))
        .map(|node| {
            let rect = node.rect();
            (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
        })
}

fn wait_for(window: &mut Window, label: &str) -> (f32, f32) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        window.draw();
        if let Some(point) = locate(window, label) {
            return point;
        }
        assert!(Instant::now() < until, "missing {label}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(window: &mut Window, label: &str) {
    let position = wait_for(window, label);
    for kind in [PointerKind::Moved, PointerKind::Down, PointerKind::Up] {
        window.send(Event::Pointer(Pointer {
            kind,
            position,
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        window.draw();
    }
}

fn overlap(count: usize, dominant: bool) -> String {
    let mut j = Journal::new(json!({}));
    j.push(1, "turn.start", json!({"id":"t"})).push(
        1,
        "message",
        json!({"role":"user","text":"parallel"}),
    );
    let calls: Vec<_> = (0..count).map(|i| json!({"id":format!("c{i}"),"name":"shell","arguments":{"action":"run","command":format!("command {i}")}})).collect();
    j.push(1, "message", json!({"role":"assistant","tool_calls":calls}));
    for i in 0..count {
        let duration = if dominant {
            if i == 0 { 30_000 } else { 1 }
        } else {
            1000
        };
        let end = if dominant { 31 } else { 2 };
        j.push(end, "message", json!({"role":"tool","tool_call_id":format!("c{i}"),"text":"done","run":{"start":staged_feed::at(1),"duration_ms":duration}}));
    }
    j.push(
        if dominant { 31 } else { 2 },
        "turn.end",
        json!({"id":"t","status":"done"}),
    );
    j.text()
}

/// Count noninteractive overview nodes in the depth above the command group.
fn overview_cells(window: &Window) -> usize {
    let layout: serde_json::Value =
        serde_json::from_str(&window.script.handler().layout_json()).unwrap();
    let nodes = layout["nodes"].as_array().unwrap();
    let command = nodes
        .iter()
        .find(|n| n["kind"] == "button" && n["name"] == "command")
        .unwrap();
    let row = command["parent"].as_u64().unwrap();
    let plot = nodes[usize::try_from(row).expect("layout row fits in usize")]["parent"]
        .as_u64()
        .unwrap();
    let depth = nodes
        .iter()
        .find(|n| n["parent"] == plot && n["i"].as_u64().is_some_and(|i| i < row))
        .unwrap()["i"]
        .as_u64()
        .unwrap();
    nodes
        .iter()
        .filter(|n| {
            n["parent"] == depth
                && n["kind"] == "container"
                && n["rect"][3].as_f64().is_some_and(|h| h > 20.0)
                && !n["flags"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f == "hit" || f == "focus")
        })
        .count()
}

fn scripts() -> String {
    let mut j = Journal::new(json!({}));
    j.push(0, "turn.start", json!({"id":"t"})).push(
        0,
        "message",
        json!({"role":"user","text":"build"}),
    );
    let commands = [
        "set -e\ncargo test",
        "set -e\ncargo test",
        "set -e\ncargo build",
    ];
    for (i, command) in (0_u32..).zip(commands) {
        let t = 1 + i * 2;
        j.call(
            t,
            &format!("c{i}"),
            "shell",
            json!({"action":"run","command":command}),
            json!({"text":"done"}),
        );
    }
    j.push(8, "turn.end", json!({"id":"t","status":"done"}));
    j.text()
}

fn sample_hover_resize(window: &mut Window, directory: &Path, name: &str) {
    let mut samples = Vec::new();
    for i in 0..24 {
        window.send(Event::Pointer(Pointer {
            kind: PointerKind::Moved,
            position: (if i % 2 == 0 { 100.0 } else { 1080.0 }, 180.0),
            button: None,
            clicks: 0,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        window.measured_draw(&mut samples);
        if i % 4 == 0 {
            window.send(Event::Resized {
                size: (if i % 8 == 0 { 1100.0 } else { 1200.0 }, 800.0),
                scale: 2.0,
            });
            window.measured_draw(&mut samples);
        }
    }
    assert_ne!(samples.len(), 0);
    assert!(
        samples.iter().all(|sample| sample.2 <= 200),
        "unbounded visible node count"
    );
    let mut raw = String::from("frame\twall_ns\tui_ns\tnodes\n");
    for (i, (wall, cpu, nodes)) in samples.iter().enumerate() {
        use std::fmt::Write as _;
        writeln!(raw, "{i}\t{wall}\t{cpu}\t{nodes}").unwrap();
    }
    std::fs::write(directory.join(format!("{name}-frames.tsv")), raw).unwrap();
    println!(
        "{name} samples={} worst_wall_ns={} worst_ui_ns={} max_nodes={}",
        samples.len(),
        samples.iter().map(|s| s.0).max().unwrap(),
        samples.iter().map(|s| s.1).max().unwrap(),
        samples.iter().map(|s| s.2).max().unwrap()
    );
}

fn captures(directory: &Path) {
    std::fs::create_dir_all(directory).unwrap();
    let mut dense = open(&overlap(49, false));
    wait_for(&mut dense, "Inspect small frames");
    dense.save(directory, "overlap");
    click(&mut dense, "Inspect small frames");
    wait_for(&mut dense, "command 0");
    dense.save(directory, "overlap-left");
    click(&mut dense, "Next section");
    click(&mut dense, "command 48");
    dense.save(directory, "overlap-right-selected");
    let mut common_plot_width: Option<f32> = None;
    for count in [47, 48, 49] {
        let mut window = open(&overlap(count, false));
        wait_for(
            &mut window,
            if count < 49 {
                "command "
            } else {
                "Inspect small frames"
            },
        );
        let geometry = window.script.handler().geometry();
        let visible = (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .filter(|n| n.role() == Role::Button && n.label().starts_with("command "))
            .count();
        let plot_width = (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.role() == Role::Button && n.label() == "Session")
            .unwrap()
            .rect()
            .w
            + 2.0;
        if let Some(width) = common_plot_width {
            assert!((plot_width - width).abs() < 0.01);
        }
        common_plot_width = Some(plot_width);
        let cells = overview_cells(&window);
        println!(
            "threshold count={count} visible={visible} overview={cells} plot_width={plot_width}"
        );
        assert_eq!(visible, if count <= 48 { count } else { 0 });
        assert_eq!(cells, if count == 49 { 64 } else { 0 });
        window.save(directory, &format!("threshold-{count}"));
        if count == 49 {
            sample_hover_resize(&mut window, directory, "dense-hover-resize");
        }
    }
    let mut dominant = open(&overlap(2049, true));
    wait_for(&mut dominant, "Inspect small frames");
    wait_for(&mut dominant, "command 0");
    let geometry = dominant.script.handler().geometry();
    let rect = |name: &str| {
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.role() == Role::Button && n.label() == name)
            .expect(name)
            .rect()
    };
    let root_width = rect("Session").w + 2.0;
    let actual = rect("command 0").w;
    let weight = dominant
        .desk()
        .shown_timeline_mut()
        .unwrap()
        .breakdown
        .profile()
        .unwrap()
        .root()
        .unwrap()
        .weight();
    let expected = root_width * 30_000.0 / weight as f32 - 2.0;
    println!(
        "dominant actual={actual} expected={expected} plot={root_width} total_weight={weight}"
    );
    assert!(
        (actual - expected).abs() < 1.0,
        "dominant bar changed geometry"
    );
    click(&mut dominant, "command 0");
    wait_for(&mut dominant, "Show in transcript");
    dominant.save(directory, "dominant-selected");
    sample_hover_resize(&mut dominant, directory, "dominant-hover-resize");
    let mut shell = open(&scripts());
    wait_for(&mut shell, "cargo build");
    shell.save(directory, "shell-groups");
    click(&mut shell, "cargo test");
    assert!(
        locate(&shell, "Show in transcript").is_none(),
        "repeated command has no unique target"
    );
    shell.save(directory, "shell-repeated");
    click(&mut shell, "cargo build");
    wait_for(&mut shell, "Show in transcript");
    shell.save(directory, "shell-selected");
}

#[test]
#[ignore = "offscreen Metal capture; EV_PROFILER_CAPTURE names the output directory"]
fn real_journal_profiler_captures() {
    captures(Path::new(
        &std::env::var_os("EV_PROFILER_CAPTURE").expect("capture directory"),
    ));
}
