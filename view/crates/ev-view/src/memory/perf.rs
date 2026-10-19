//! Cases for `ev-view perf` on memory: a project page of 200 facts, the
//! most a scope holds (40 draw until the reader asks for all), with
//! proposals, drawn first and after a change.

use std::time::Duration;

use ev_client::{MemoryList, Proposal};
use ev_protocol::{Fact, LEVEL_PROJECT};
use gpui::{App, AppContext as _, Entity};

use super::{MemoryPanel, Scope};
use crate::bench::{self, Case};

pub const CASES: &[Case] = &[
    Case::new("memory.first_frame", 20_000, first_frame),
    // a fact that changed elsewhere: the panel lists again and redraws.
    Case::new("memory.update", 4_000, update),
];

const FACTS: usize = 200;
const FRAMES: usize = 60;
const KEY: &str = "github.com/cirocosta/ev";

fn list(changed: usize) -> MemoryList {
    let now = chrono::Utc::now().fixed_offset();
    let facts = (0..FACTS)
        .map(|i| Fact {
            id: format!("m{i:010x}"),
            level: LEVEL_PROJECT.into(),
            scope: KEY.into(),
            text: format!(
                "Fact {i}: run make check before committing; the {} suite needs a quiet machine{}.",
                ["go", "cargo", "view"][i % 3],
                if i == changed { " and TZ=UTC" } else { "" },
            ),
            pinned: i < 3,
            updated: Some(now - chrono::Duration::minutes(i64::try_from(i).unwrap_or(0))),
            ..Fact::default()
        })
        .collect();
    MemoryList {
        facts,
        project: KEY.into(),
        ..MemoryList::default()
    }
}

fn proposals() -> Vec<Proposal> {
    (0..3)
        .map(|i| Proposal {
            id: format!("p{i}"),
            kind: "forget".into(),
            fact: format!("m{:010x}", 100 + i),
            scope: KEY.into(),
            text: "An older fact that a newer one replaced.".into(),
            reason: "The newer fact says the same with the reason.".into(),
            ..Proposal::default()
        })
        .collect()
}

fn panel(cx: &mut App) -> Entity<MemoryPanel> {
    cx.new(|_| {
        let mut panel = MemoryPanel::detached(bench::offline_client(), Scope::Project(KEY.into()));
        panel.set_list(list(FACTS), proposals());
        panel
    })
}

fn first_frame(cx: &mut App) -> Vec<Duration> {
    bench::first_frames(cx, 5, panel)
}

fn update(cx: &mut App) -> Vec<Duration> {
    let view = panel(cx);
    let window = bench::window(cx, |_, _| view.clone());
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            view.update(cx, |panel, cx| {
                panel.set_list(list(i % FACTS), proposals());
                cx.notify();
            });
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}
