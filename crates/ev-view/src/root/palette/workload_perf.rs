use super::*;
use crate::bench::{Timer, headless};
use std::hint::black_box;

#[gpui::test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_palette(cx: &mut gpui::TestAppContext) {
    for count in [8, 512, 8192] {
        let items = (0..count)
            .map(|i| {
                let labels = [
                    "needle beginning",
                    "prefix needle",
                    "prefixneedle",
                    "n_e_e_d_l_e",
                ];
                Item::new(
                    "Session",
                    format!("{} {i}", labels[i % 4]),
                    String::new(),
                    Target::Machine(String::new()),
                )
            })
            .collect();
        let (palette, view_cx) =
            cx.add_window_view(|window, cx| Palette::new(items, Mode::Everything, window, cx));
        palette.update(view_cx, |palette, _| {
            for query in ["", "needle", "absent"] {
                headless::measure(&format!("viewer.palette.{count}.{query}"), count, || {
                    let timer = Timer::start();
                    palette.filter(black_box(query));
                    black_box(&palette.shown);
                    (timer.stop(), 1)
                });
            }
        });
    }
}
