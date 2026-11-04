//! Owner-thread work of the workspace explorer, including real inspector frames.
use std::fmt::Write as _;
use std::hint::black_box;

use ev_gui::{App, AppContext as _, Entity, ScrollStrategy};
use ev_protocol::{DirectoryListing, FileEntry};

use super::{CACHE_LIMIT, Explorer, ROW_LIMIT, SessionView};
use crate::bench::{self, Case, Sample, Timer};

pub const CASES: &[Case] = &[
    Case::new("explorer.scroll", 8_333, scroll),
    Case::new("explorer.flatten", 16_667, flatten),
    Case::new("explorer.badges", 8_333, badges),
    // keys typed into a file beside the open Files tab: the file's header
    // and editor draw again, and the 10,100-row tree is reused.
    Case::new("explorer.file_type", 8_333, file_type),
];

const FRAMES: usize = 200;
const DIRECTORIES: usize = 100;
const FILES: usize = 100;
// the server returns at most 4096 entries per directory.
const ENTRY_LIMIT: usize = 4096;

fn session(cx: &mut App) -> Entity<SessionView> {
    cx.new(|cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "perf".into(),
            "explorer-perf".into(),
            bench::offline_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    })
}

// all listings are already fetched; no socket or task scheduling is timed.
// `git` marks every row, the worst case of a dirty working tree.
fn seed(explorer: &mut Explorer, directories: usize, files: usize, root_files: usize, git: &str) {
    explorer.files = true;
    let mut entries = Vec::with_capacity(directories + root_files);
    for i in 0..directories {
        let path = format!("module-{i:03}");
        entries.push(FileEntry {
            name: path.clone(),
            directory: true,
            git_status: git.into(),
        });
        explorer.expanded.insert(path.clone());
        explorer.cache.insert(
            path.clone(),
            Ok(DirectoryListing {
                path,
                entries: file_entries(files, git),
                truncated: false,
                git_deferred: false,
            }),
        );
    }
    entries.extend(file_entries(root_files, git));
    explorer.cache.insert(
        String::new(),
        Ok(DirectoryListing {
            path: String::new(),
            entries,
            truncated: false,
            git_deferred: false,
        }),
    );
    explorer.changed();
}

fn file_entries(count: usize, git: &str) -> Vec<FileEntry> {
    (0..count)
        .map(|i| FileEntry {
            name: format!("component-{i:04}.rs"),
            directory: false,
            git_status: git.into(),
        })
        .collect()
}

// 100 directories plus 100 files each: 10,100 rows, using 101 of the
// 128 cache slots. rendering must rebuild these rows even though the
// uniform list only lays out the few dozen rows visible in the inspector.
fn scroll(cx: &mut App) -> Vec<Sample> {
    scroll_tree(cx, "")
}

// the scroll above with a Git badge and colored name on every row.
fn badges(cx: &mut App) -> Vec<Sample> {
    scroll_tree(cx, "M")
}

fn scroll_tree(cx: &mut App, git: &str) -> Vec<Sample> {
    let previous = crate::layout::Panes::of(cx);
    cx.set_global(crate::layout::Panes::default());
    let view = session(cx);
    view.update(cx, |view, _| {
        seed(&mut view.exploring, DIRECTORIES, FILES, 0, git);
        assert_eq!(view.exploring.rows().len(), DIRECTORIES * (FILES + 1));
    });
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            let step = if i < FRAMES / 2 { i } else { FRAMES - 1 - i };
            let start = Timer::start();
            window
                .update(cx, |view, _, cx| {
                    view.exploring
                        .scroll
                        .scroll_to_item(step * 90, ScrollStrategy::Top);
                    // force the real SessionView render, not just a cached list scroll.
                    cx.notify();
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    cx.set_global(previous);
    frames
}

// frames after each key typed into an open file, in insert mode, with
// the 10,100-row tree of `scroll` in the inspector.
fn file_type(cx: &mut App) -> Vec<Sample> {
    use ev_gui::EntityInputHandler as _;
    let previous = crate::layout::Panes::of(cx);
    cx.set_global(crate::layout::Panes::default());
    let view = session(cx);
    let mut source = String::new();
    for i in 0..2000 {
        let _ = writeln!(source, "    let value_{i} = compute(value, {i}); // step");
    }
    view.update(cx, |view, cx| {
        seed(&mut view.exploring, DIRECTORIES, FILES, 0, "");
        view.show_file("module-000/component-0000.rs", source, cx);
    });
    let editor = view.read(cx).file_editor().expect("an open file");
    let window = bench::window(cx, |_, _| view);
    bench::draw(cx, window);
    window
        .update(cx, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.replace_text_in_range(None, "o", window, cx);
            });
        })
        .unwrap();
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            let start = Timer::start();
            window
                .update(cx, |_, window, cx| {
                    editor.update(cx, |editor, cx| {
                        let key = if i % 40 == 39 { "\n" } else { "x" };
                        editor.replace_text_in_range(None, key, window, cx);
                    });
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    cx.set_global(previous);
    frames
}

// fill all 128 cache slots with 4096 entries each: the root has 127
// expanded directories and 3969 files, each directory has 4096 files.
// this represents 524,288 entries at the listing/cache limits. row construction
// must stop at ROW_LIMIT and include a capacity notice rather than block a frame.
// this isolates row construction, not rendering; scroll above covers frames.
fn flatten(cx: &mut App) -> Vec<Sample> {
    let view = session(cx);
    view.update(cx, |view, _| {
        let directories = CACHE_LIMIT - 1;
        seed(
            &mut view.exploring,
            directories,
            ENTRY_LIMIT,
            ENTRY_LIMIT - directories,
            "M",
        );
        assert_eq!(view.exploring.cache.len(), CACHE_LIMIT);
        let expected = ROW_LIMIT + 1;
        assert_eq!(view.exploring.rows().len(), expected);
        (0..30)
            .map(|_| {
                let start = Timer::start();
                let rows = black_box(&view.exploring).rows();
                let elapsed = start.stop();
                assert_eq!(black_box(&rows).len(), expected);
                // destruction is untimed, matching a rows-building microbenchmark.
                elapsed
            })
            .collect()
    })
}
