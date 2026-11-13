//! bounded archive workloads; only visible records are laid out.

use ev_gui::{App, AppContext as _, Entity, px};

use super::{Library, Record};
use crate::bench::{self, Case, Sample, Timer};

pub const CASES: &[Case] = &[
    Case::new("archives.10k.frame", 8_333, frames),
    Case::new("archives.10k.scroll", 8_333, scroll),
    Case::new("archives.10k.search_notify", 8_333, search_notify),
];

fn library(cx: &mut App) -> Entity<Library> {
    let records = (0..10_000)
        .map(|i| {
            let mut session = crate::root::fixture::session(i);
            session.status = "closed".into();
            session.title = format!("Investigate retry ordering and preserve request cancellation {i}");
            session.review = Some(ev_client::ArchiveReview {
                summary: "Requests preserve cancellation and return the original response. The regression suite covers concurrent retries.".into(),
                labels: vec!["reliability".into(), "networking".into()],
                ..Default::default()
            });
            Record { machine: "local".into(), session, offline: false }
        })
        .collect();
    cx.new(|cx| Library::new(records, None, cx))
}

fn frames(cx: &mut App) -> Vec<Sample> {
    let view = library(cx);
    let window = bench::window(cx, |_, _| view.clone());
    bench::draw(cx, window);
    let samples = (0..60)
        .map(|_| {
            view.update(cx, |_, cx| cx.notify());
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}

fn scroll(cx: &mut App) -> Vec<Sample> {
    let view = library(cx);
    let window = bench::window(cx, |_, _| view.clone());
    bench::draw(cx, window);
    let samples = (0..60)
        .map(|i| {
            view.update(cx, |view, cx| {
                view.list.scroll_to(ev_gui::ListOffset {
                    item_ix: i * 10,
                    offset_in_item: px(0.),
                });
                cx.notify();
            });
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}

fn search_notify(cx: &mut App) -> Vec<Sample> {
    let view = library(cx);
    (0..60)
        .map(|_| {
            let timer = Timer::start();
            view.update(cx, |view, cx| {
                view.search_changed(cx);
            });
            timer.stop()
        })
        .collect()
}
