//! Cases for `ev-view perf` on the window's sidebar: 300 sessions on
//! three machines, folded or with many projects and archives open, a
//! hover card, and the frames of the breathing dots.

use std::collections::HashSet;
use std::time::Duration;

use gpui::{App, AppContext as _, WindowHandle, point, px};

use super::fixture::{at, machines};
use super::{Key, Keys, Root, Seen, by_project, entries, nest};
use crate::bench::{self, Case};

pub const CASES: &[Case] = &[
    // a frame after the root changed, which draws the sidebar again.
    Case::new("sidebar.folded", 6_000, |cx| changes(cx, false)),
    // too slow: every row lays out and paints, shown or not; the budget
    // keeps it from getting worse until the list draws only what shows.
    // about 16 ms on a quiet M2 for some 600 rows in both sections.
    Case::new("sidebar.open", 40_000, |cx| changes(cx, true)),
    Case::new("sidebar.card", 40_000, card),
    Case::new("sidebar.first_frame", 80_000, first_frame),
    Case::new("sidebar.scroll", 40_000, scroll),
    // a frame of the halos reuses the sidebar and the session view.
    Case::new("sidebar.halo", 3_000, halo),
];

const FRAMES: usize = 60;
const SCROLL_FRAMES: usize = 100;
const SCROLL_STEP: f32 = 40.;

/// Opens what a busy reader has open: every project with its archived
/// sessions, every machine with two of its projects, and every session's
/// subagents.
fn unfold(root: &mut Root) {
    let Ok(machines) = &root.machines else {
        return;
    };
    let all = entries(machines);
    let keys = Keys::new(&all);
    let mut projects = HashSet::new();
    let mut opened = HashSet::new();
    let mut archives: HashSet<String> = ["projects".to_string()].into();
    let (top, _) = nest(&all);
    for (key, _) in by_project(&top, &keys) {
        archives.insert(format!("p/{key}"));
        projects.insert(key);
    }
    for m in machines {
        let name = m.server.machine.clone();
        archives.insert(format!("m/{name}"));
        let mine: Vec<_> = all.iter().copied().filter(|(n, _)| *n == name).collect();
        let (top, _) = nest(&mine);
        for (key, _) in by_project(&top, &keys).into_iter().take(2) {
            archives.insert(format!("m/{name}/{key}"));
            opened.insert((name.clone(), key));
        }
    }
    let unfolded = all
        .iter()
        .map(|(m, s)| ((*m).to_string(), s.id.clone()))
        .collect();
    root.opened_machines = machines.iter().map(|m| m.server.machine.clone()).collect();
    root.opened_projects = projects;
    root.opened = opened;
    root.archives = archives;
    root.unfolded = unfolded;
}

fn open(cx: &mut App, unfolded: bool) -> WindowHandle<Root> {
    let root = root(cx, unfolded);
    bench::window(cx, |_, _| root)
}

fn root(cx: &mut App, unfolded: bool) -> gpui::Entity<Root> {
    let machines = machines();
    let (tx, rx) = async_channel::bounded(1);
    // the feed stays open while the window lives.
    std::mem::forget(tx);
    cx.new(|cx| {
        // half the finished turns ended before the record started.
        let mut root = Root::with_feed(None, rx, Seen::new(at(150)), cx);
        root.machines = Ok(machines);
        if unfolded {
            unfold(&mut root);
        }
        root
    })
}

/// Frames that each follow a change of the root.
fn frames(
    cx: &mut App,
    window: WindowHandle<Root>,
    mut change: impl FnMut(&mut Root, usize),
) -> Vec<Duration> {
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            window
                .update(cx, |root, _, cx| {
                    change(root, i);
                    cx.notify();
                })
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

fn changes(cx: &mut App, unfolded: bool) -> Vec<Duration> {
    let window = open(cx, unfolded);
    frames(cx, window, |_, _| {})
}

/// Frames with a hover card that opens and closes.
fn card(cx: &mut App) -> Vec<Duration> {
    let window = open(cx, true);
    let key: Key = ("mac".into(), format!("{:032x}", 0));
    frames(cx, window, |root, i| {
        root.card = (i % 2 == 0).then(|| key.clone());
    })
}

fn first_frame(cx: &mut App) -> Vec<Duration> {
    bench::first_frames(cx, 5, |cx| root(cx, true))
}

/// Frames as the reader scrolls the open sidebar from the top.
fn scroll(cx: &mut App) -> Vec<Duration> {
    let window = open(cx, true);
    bench::draw(cx, window);
    let frames = (0..SCROLL_FRAMES)
        .map(|i| {
            window
                .update(cx, |root, _, cx| {
                    let y = SCROLL_STEP * f32::from(u16::try_from(i + 1).unwrap());
                    root.sidebar_scroll.set_offset(point(px(0.), px(-y)));
                    // a scroll wheel event draws the scrolled view again.
                    root.sidebar_view.update(cx, |_, cx| cx.notify());
                })
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames of the breathing dots alone, over sessions that wait.
fn halo(cx: &mut App) -> Vec<Duration> {
    let window = open(cx, true);
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|_| {
            window
                .update(cx, |root, _, cx| root.halos.update(cx, |_, cx| cx.notify()))
                .unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}
