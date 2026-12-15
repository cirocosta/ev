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

fn overlap() -> String {
    let mut j = Journal::new(json!({}));
    j.push(0, "turn.start", json!({"id":"t"})).push(
        0,
        "message",
        json!({"role":"user","text":"parallel"}),
    );
    let calls: Vec<_> = (0..49).map(|i| json!({"id":format!("c{i}"),"name":"shell","arguments":{"action":"run","command":format!("command {i}")}})).collect();
    j.push(1, "message", json!({"role":"assistant","tool_calls":calls}));
    for i in 0..49 {
        j.push(2, "message", json!({"role":"tool","tool_call_id":format!("c{i}"),"text":"done","run":{"start":staged_feed::at(1),"duration_ms":1000}}));
    }
    j.push(3, "turn.end", json!({"id":"t","status":"done"}));
    j.text()
}

fn scripts() -> String {
    let mut j = Journal::new(json!({}));
    j.push(0, "turn.start", json!({"id":"t"})).push(
        0,
        "message",
        json!({"role":"user","text":"build"}),
    );
    for (i, command) in [
        "set -e\ncargo test",
        "set -e\ncargo test",
        "set -e\ncargo build",
    ]
    .iter()
    .enumerate()
    {
        let t = 1 + i as u32 * 2;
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

fn captures(directory: &Path) {
    std::fs::create_dir_all(directory).unwrap();
    let mut dense = open(&overlap());
    wait_for(&mut dense, "Inspect small frames");
    dense.save(directory, "overlap");
    click(&mut dense, "Inspect small frames");
    wait_for(&mut dense, "command 0");
    dense.save(directory, "overlap-left");
    click(&mut dense, "Next section");
    click(&mut dense, "command 48");
    dense.save(directory, "overlap-right-selected");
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
