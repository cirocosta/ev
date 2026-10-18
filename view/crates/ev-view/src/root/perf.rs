//! Timing of the sidebar in a headless window: a frame with about 300
//! sessions, a hover card that opens and closes, and the frames the dots
//! ask for. Run it with `make view-perf`. The headless window shapes no
//! text, so a real frame costs more; the budgets leave room for that.

use std::time::{Duration, Instant};

use ev_client::{Client, Endpoint, Server, SessionInfo};
use gpui::{AnyView, AppContext, Context, Render, TestAppContext, VisualTestContext, Window};

use super::{Key, Root, Seen};
use crate::feed::MachineSessions;

const SESSIONS: usize = 300;
const PROJECTS: usize = 24;
/// A frame of the sidebar as it opens, with its projects folded: 24
/// project rows over 300 sessions. On an Apple M2 laptop it takes about
/// 1.4 ms, and 2 ms with a hover card toggling.
const FOLDED_BUDGET: Duration = Duration::from_millis(6);
/// A frame with every project and archive open, about 330 rows; the
/// sidebar lays out every row, shown or not, in about 9 ms. It draws only
/// when the root changes, never on a frame of the halos.
const OPEN_BUDGET: Duration = Duration::from_millis(40);
/// A frame of the halos, which reuses the sidebar and the session view:
/// about 0.8 ms with 50 moving dots, in release.
const HALO_BUDGET: Duration = Duration::from_millis(3);

fn at(minutes_ago: i64) -> ev_protocol::Time {
    (chrono::Utc::now() - chrono::Duration::minutes(minutes_ago)).fixed_offset()
}

/// A session of a varied listing: a few wait for the reader, some run,
/// some finished unread, a third are archived, and the rest are idle.
fn session(i: usize) -> SessionInfo {
    let status = match i % 30 {
        0 => "approval",
        1 => "question",
        2..=4 => "running",
        _ if i.is_multiple_of(3) => "closed",
        _ => "idle",
    };
    let ended = i64::try_from(i).unwrap_or(0) + 1;
    let mut value = serde_json::json!({
        "id": format!("{i:032x}"),
        "cwd": format!("/Users/x/workspace/project-{}", i % PROJECTS),
        "repo": format!("github.com/x/project-{}", i % PROJECTS),
        "title": format!("Session {i} with a title long enough to truncate in the sidebar"),
        "status": status,
        "updated": at(ended),
        "controller": if i.is_multiple_of(7) { "ev-term-1" } else { "" },
        "model": "gpt-6", "effort": "high",
        "ended": {"time": at(ended), "status": if i.is_multiple_of(11) { "failed" } else { "done" }},
        "plan": {"title": "Ship", "done": 2, "total": 5, "current": "test"},
    });
    if status == "approval" {
        value["approval"] = serde_json::json!({
            "id": "a", "tool": "shell", "effect": "run make", "hint": "make test",
        });
    }
    if status == "question" {
        value["question"] = serde_json::json!({"id": "q", "call_id": "c", "questions": [
            {"question": "Which one?", "options": [{"title": "This"}, {"title": "That"}]},
        ]});
    }
    if status == "running" {
        value["turn"] = "t".into();
        value["started"] = serde_json::to_value(at(2)).unwrap();
    }
    serde_json::from_value(value).unwrap()
}

fn listing(sessions: impl Iterator<Item = SessionInfo>) -> Vec<MachineSessions> {
    let client = Client::new(
        Endpoint::Socket("/nonexistent/ev.sock".into()),
        "ev-view-perf",
    );
    vec![MachineSessions {
        server: Server {
            machine: "mac".into(),
            client,
            local: true,
            host: None,
        },
        sessions: Ok(sessions.collect()),
        activity: None,
        stale: None,
    }]
}

/// A window whose root lists `machines`; `open` opens every project and
/// archive, so that every row draws.
fn window(
    cx: &mut TestAppContext,
    machines: Vec<MachineSessions>,
    open: bool,
) -> (gpui::Entity<Root>, &mut VisualTestContext) {
    let (tx, rx) = async_channel::bounded(1);
    drop(tx);
    // half the finished turns ended before the record started.
    let seen = Seen::new(at(150));
    let (root, cx) = cx.add_window_view(move |_, cx| {
        let mut root = Root::with_feed(None, rx, seen, cx);
        root.machines = Ok(machines);
        root
    });
    if open {
        root.update(cx, |root, _| {
            root.archives.insert("projects".into());
            for p in 0..PROJECTS {
                let key = format!("github.com/x/project-{p}");
                root.archives.insert(format!("p/{key}"));
                root.opened_projects.insert(key);
            }
        });
    }
    (root, cx)
}

/// A frame after the root changed, which draws the sidebar again: the
/// headless window draws as the change takes effect.
fn frame(root: &gpui::Entity<Root>, cx: &mut VisualTestContext) -> Duration {
    let start = Instant::now();
    root.update(cx, |_, cx| cx.notify());
    start.elapsed()
}

/// The median and 95th percentile of the best of three runs of 60
/// frames, so that another process does not fail it.
fn timed(mut f: impl FnMut(usize) -> Duration) -> (Duration, Duration) {
    (0..3)
        .map(|_| {
            let mut times: Vec<Duration> = (0..60).map(&mut f).collect();
            times.sort();
            (times[times.len() / 2], times[times.len() * 95 / 100])
        })
        .min_by_key(|t| t.1)
        .unwrap()
}

#[test]
#[ignore = "timing; run in release with make view-perf"]
fn sidebar_frames_fit_in_a_frame() {
    let card: Key = ("mac".into(), format!("{:032x}", 0));
    for (case, open, budget) in [
        ("folded", false, FOLDED_BUDGET),
        ("open", true, OPEN_BUDGET),
    ] {
        let mut cx = TestAppContext::single();
        let (root, cx) = window(&mut cx, listing((0..SESSIONS).map(session)), open);
        let frames = timed(|_| frame(&root, cx));
        root.update(cx, |root, _| {
            root.opened_projects.insert("github.com/x/project-0".into());
        });
        let toggles = timed(|i| {
            root.update(cx, |root, _| root.card = (i % 2 == 0).then(|| card.clone()));
            frame(&root, cx)
        });
        println!(
            "perf sidebar case={case} sessions={SESSIONS} p50_us={} p95_us={} card_p50_us={} card_p95_us={}",
            frames.0.as_micros(),
            frames.1.as_micros(),
            toggles.0.as_micros(),
            toggles.1.as_micros(),
        );
        assert!(frames.1 < budget, "a {case} sidebar frame: {frames:?}");
        assert!(
            toggles.1 < budget,
            "a {case} frame with a card: {toggles:?}"
        );
    }
}

/// Counts its renders, standing in for the session view.
struct Probe(usize);

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        self.0 += 1;
        gpui::div()
    }
}

/// A window with nothing to breathe asks for no frames; a waiting
/// approval asks for the halo's, which redraw the sidebar and leave the
/// session view as it was.
#[test]
fn only_the_dots_breathe() {
    let mut cx = TestAppContext::single();
    let quiet = (0..SESSIONS)
        .map(session)
        .filter(|s| !matches!(s.status.as_str(), "approval" | "question" | "running"));
    let (root, cx) = window(&mut cx, listing(quiet), true);
    frame(&root, cx);
    root.read_with(cx, |root, _| {
        assert!(root.breath.is_none(), "an idle window asks for frames");
    });

    let mut cx = TestAppContext::single();
    let (root, cx) = window(&mut cx, listing((0..SESSIONS).map(session)), true);
    let probe = cx.new(|_| Probe(0));
    root.update(cx, |root, _| {
        root.probe = Some(AnyView::from(probe.clone()));
    });
    frame(&root, cx);
    let interval = root.read_with(cx, |root, _| root.breath.as_ref().map(|(every, _)| *every));
    assert_eq!(interval, Some(Duration::from_millis(50)));
    let (halos, sidebar) = root.read_with(cx, |root, _| {
        (root.halos.clone(), root.sidebar_view.clone())
    });
    let count = |cx: &mut VisualTestContext| {
        (
            probe.read_with(cx, |p, _| p.0),
            sidebar.read_with(cx, |s, _| s.renders),
            halos.read_with(cx, |h, _| h.frames),
        )
    };
    let drawn = sidebar.read_with(cx, |s, _| s.renders);
    frame(&root, cx);
    assert_eq!(
        sidebar.read_with(cx, |s, _| s.renders),
        drawn + 1,
        "a change of the root draws the sidebar once"
    );
    let before = count(cx);
    assert!(before.0 > 0 && before.1 > 0, "nothing drew: {before:?}");
    let mut breaths = Vec::new();
    for _ in 0..30 {
        let start = Instant::now();
        halos.update(cx, |_, cx| cx.notify());
        breaths.push(start.elapsed());
    }
    let after = count(cx);
    assert_eq!(
        (after.0, after.1),
        (before.0, before.1),
        "a breath redrew more than the halos"
    );
    assert_eq!(after.2, before.2 + 30, "a breath is one frame of the halos");
    breaths.sort();
    let breath = breaths[breaths.len() / 2];
    println!(
        "perf halo_frame p50_us={} spots={}",
        breath.as_micros(),
        root.read_with(cx, |root, _| root.spots.borrow().len())
    );
    if !cfg!(debug_assertions) {
        assert!(breath < HALO_BUDGET, "a frame of the halos took {breath:?}");
    }

    // folded projects draw no dots, so nothing breathes.
    root.update(cx, |root, _| root.projects_folded = true);
    frame(&root, cx);
    root.read_with(cx, |root, _| assert!(root.breath.is_none()));
}
