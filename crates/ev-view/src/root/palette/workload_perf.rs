use super::*;
use crate::bench::{Timer, headless};
use std::hint::black_box;

const FILE_COUNT: usize = 50_000;

fn sessions(count: usize) -> Vec<Item> {
    let labels = [
        "needle beginning",
        "prefix needle",
        "prefixneedle",
        "n_e_e_d_l_e",
    ];
    (0..count)
        .map(|i| {
            Item::new(
                "Session",
                format!("{} {i}", labels[i % labels.len()]),
                String::new(),
                Target::Session(("bench-machine".into(), format!("{i:032x}"))),
            )
        })
        .collect()
}

fn files() -> Vec<Item> {
    (0..FILE_COUNT)
        .map(|i| {
            let name = match i % 4 {
                0 => "needle.rs",
                1 => "prefix_needle_test.rs",
                2 => "n_e_e_d_l_e.rs",
                _ => "CAFÉ_東京.rs",
            };
            file_item(format!("workspace/module_{i:05}/src/{name}"))
        })
        .collect()
}

// logical UTF-8 input: both indexed search fields plus query, once each.
// This is not item count, heap footprint, or the number of bytes actually
// visited (scope exclusion and short-circuit matching deliberately vary that).
fn input_bytes(items: &[Item], query: &str) -> usize {
    items
        .iter()
        .map(|item| item.name_key.len() + item.key.len())
        .sum::<usize>()
        + query.len()
}

#[ev_gui::test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_palette(cx: &mut ev_gui::TestAppContext) {
    for count in [8, 512, 8192] {
        let items = sessions(count);
        let bytes = input_bytes(&items, "");
        let (palette, view_cx) =
            cx.add_window_view(|window, cx| Palette::new(items, Mode::Everything, window, cx));
        palette.update(view_cx, |palette, _| {
            for query in ["", "needle", "absent"] {
                headless::measure(
                    &format!("viewer.palette.{count}.{query}"),
                    bytes + query.len(),
                    || {
                        let timer = Timer::start();
                        palette.filter(black_box(query));
                        black_box(&palette.shown);
                        (timer.stop(), 1)
                    },
                );
            }
        });
    }

    let items = files();
    let bytes = input_bytes(&items, "");
    let (palette, view_cx) =
        cx.add_window_view(|window, cx| Palette::new(items, Mode::Files, window, cx));
    palette.update(view_cx, |palette, _| {
        for (name, query) in [
            ("empty", ""),
            ("needle", "needle"),
            ("absent", "absent"),
            ("multitoken", "needle src"),
            ("unicode", "café 東京"),
        ] {
            headless::measure(
                &format!("viewer.palette.files.50000.{name}"),
                bytes + query.len(),
                || {
                    let timer = Timer::start();
                    palette.filter(black_box(query));
                    black_box(&palette.shown);
                    (timer.stop(), 1)
                },
            );
            assert_eq!(palette.shown.is_empty(), name == "absent");
        }
    });

    // Refresh reads the editor, not palette.text. Use an empty editor/query
    // consistently, and select the last result to force identity preservation
    // through the full ranked list rather than just its first ten entries.
    palette.update(view_cx, |palette, cx| {
        palette
            .query
            .update(cx, |editor, cx| editor.set_text("", cx));
        palette.filter("");
        palette.selected = Some(palette.shown.len() - 1);
        let selected = palette.selected_identity();
        headless::measure(
            "viewer.palette.files.50000.refresh_selected_near_end",
            bytes,
            || {
                let incoming = files();
                let timer = Timer::start();
                palette.replace_items(black_box(incoming), true, cx);
                black_box(&palette.shown);
                let sample = timer.stop();
                assert_eq!(palette.selected_identity(), selected);
                (sample, 1)
            },
        );

        // A listing refresh must retain the large file corpus and its selected
        // target while Files is active. Build and clone no candidates on-clock.
        let listing = sessions(512);
        let refresh_bytes = bytes + input_bytes(&listing, "");
        headless::measure(
            "viewer.palette.files.50000.nonfile_refresh.512",
            refresh_bytes,
            || {
                let incoming = listing.clone();
                let timer = Timer::start();
                palette.replace_items(black_box(incoming), false, cx);
                black_box(&palette.shown);
                let sample = timer.stop();
                assert_eq!(palette.selected_identity(), selected);
                assert_eq!(palette.shown.len(), FILE_COUNT);
                (sample, 1)
            },
        );
    });
}
