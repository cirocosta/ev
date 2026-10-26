//! Server-owned provider call metrics. No journal reconstruction or client samples.
// display ratios and chart heights need no exact wide-integer precision.
#![allow(clippy::cast_precision_loss)]

use crate::{feed, projects, theme};
use gpui::{
    Context, Div, IntoElement, ParentElement, Render, Styled, Task, Window, div, prelude::*, px,
    relative,
};

#[derive(Clone, Default)]
struct Point {
    label: String,
    p99_ms: Option<u64>,
}

#[derive(Clone, Default)]
struct Row {
    provider: String,
    model: String,
    effort: String,
    calls: u64,
    cancelled: u64,
    in_flight: u64,
    retries: u64,
    rate: Option<f64>,
    errors: Option<f64>,
    p50: Option<u64>,
    p95: Option<u64>,
    p99: Option<u64>,
    points: Vec<Point>,
    latency_complete: bool,
}

pub(super) struct ProviderMetrics {
    client: ev_client::Client,
    window: &'static str,
    expanded: bool,
    rows: Vec<Row>,
    detail: String,
    error: Option<String>,
    received: bool,
    select_window: Option<std::sync::Arc<std::sync::Mutex<&'static str>>>,
    poll: Task<()>,
    controls: Option<[gpui::FocusHandle; 3]>,
}

impl ProviderMetrics {
    pub(super) fn new(client: ev_client::Client, cx: &mut Context<Self>) -> Self {
        let mut view = Self::detached(client);
        view.start(cx);
        view
    }
    pub(super) fn detached(client: ev_client::Client) -> Self {
        Self {
            client,
            window: "15m",
            expanded: false,
            rows: Vec::new(),
            detail: String::new(),
            error: None,
            received: false,
            select_window: None,
            poll: Task::ready(()),
            controls: None,
        }
    }
    pub(super) fn set_client(&mut self, client: ev_client::Client, cx: &mut Context<Self>) {
        self.client = client;
        self.rows.clear();
        self.received = false;
        self.error = None;
        self.detail.clear();
        self.start(cx);
    }
    fn start(&mut self, cx: &mut Context<Self>) {
        let (updates, selection) = feed::provider_metrics(self.client.clone(), self.window);
        self.select_window = Some(selection);
        self.poll = feed::deliver(updates, cx, Self::apply);
    }
    fn select(&mut self, window: &'static str, cx: &mut Context<Self>) {
        if self.window == window {
            return;
        }
        self.window = window;
        self.rows.clear();
        self.received = false;
        self.error = None;
        self.detail.clear();
        if let Some(selection) = &self.select_window {
            *selection.lock().expect("metrics selection lock") = window;
        }
        cx.notify();
    }
    fn apply(&mut self, update: feed::ProviderMetricsUpdate, cx: &mut Context<Self>) {
        self.accept(update);
        cx.notify();
    }
    fn accept(&mut self, update: feed::ProviderMetricsUpdate) {
        if update.window != self.window {
            return;
        }
        match update.result {
            Ok(snapshot) => {
                self.rows = snapshot
                    .rows
                    .iter()
                    .map(|row| project(row, snapshot.observed_seconds, snapshot.window_seconds))
                    .collect();
                self.detail = format!(
                    "{}s observed · {}s window · {} dropped series calls",
                    snapshot.observed_seconds,
                    snapshot.window_seconds,
                    snapshot.dropped_series_calls
                );
                self.received = true;
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }
    #[cfg(feature = "perf")]
    pub(super) fn synthetic(&mut self) {
        self.received = true;
        self.detail = "Synthetic fixture · not live measurements".into();
        self.rows = [
            ("OpenAI", "gpt-5.4", "high", 240_u64),
            ("OpenAI", "gpt-5.4-mini", "medium", 120_u64),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (provider, model, effort, calls))| Row {
            provider: provider.into(),
            model: model.into(),
            effort: effort.into(),
            calls,
            cancelled: 2,
            in_flight: 1,
            retries: 3,
            rate: Some(calls as f64 / 15.),
            errors: Some(0.025),
            p50: Some(4200 + index as u64 * 1000),
            p95: Some(12500),
            p99: Some(21000),
            latency_complete: true,
            points: (0..16)
                .map(|i| Point {
                    label: format!("Synthetic rolling 15m p99 point {i} · not measured"),
                    p99_ms: Some(21000),
                })
                .collect(),
        })
        .collect();
    }
    fn top(&self) -> u64 {
        self.rows
            .iter()
            .flat_map(|r| &r.points)
            .filter_map(|p| p.p99_ms)
            .max()
            .unwrap_or(1)
            .max(1)
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "normalized chart heights use subpixel precision"
    )]
    fn chart(&self, row: &Row, index: usize, top: u64) -> Div {
        let mut chart = div()
            .w(px(if self.expanded { 240. } else { 110. }))
            .h(px(if self.expanded { 64. } else { 22. }))
            .flex_none()
            .flex()
            .items_end()
            .border_b_1()
            .border_color(theme::border());
        for (i, bucket) in row.points.iter().enumerate() {
            let tip = bucket.label.clone();
            chart = chart.child(
                div()
                    .id(gpui::ElementId::Name(
                        format!("provider-bucket-{index}-{i}").into(),
                    ))
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_end()
                    .tooltip(move |_, cx| cx.new(|_| BucketTip(tip.clone())).into())
                    .children(bucket.p99_ms.map(|value| {
                        div()
                            .debug_selector(move || format!("provider-bar-{index}-{i}"))
                            .w_full()
                            .when(value == 0, |bar| bar.h(px(2.)))
                            .when(value > 0, |bar| {
                                bar.h(relative((value as f64 / top as f64).clamp(0., 1.) as f32))
                            })
                            .bg(theme::muted())
                    })),
            );
        }
        chart
    }
}

impl Render for ProviderMetrics {
    #[expect(
        clippy::too_many_lines,
        reason = "keep the declarative controls and table layout adjacent"
    )]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self
            .controls
            .get_or_insert_with(|| {
                std::array::from_fn(|_| cx.focus_handle().tab_stop(true).tab_index(0))
            })
            .clone();
        let mut controls = div().flex().items_center().gap_2().text_xs();
        for (index, window) in ["15m", "1h"].into_iter().enumerate() {
            controls = controls.child(
                control(
                    gpui::ElementId::Name(format!("provider-window-{window}").into()),
                    &focus[index],
                )
                .debug_selector(move || format!("provider-window-{window}"))
                .px_2()
                .py_1()
                .rounded_md()
                .text_color(if self.window == window {
                    theme::text()
                } else {
                    theme::faint()
                })
                .hover(|s| s.bg(theme::hover()))
                .child(window)
                .on_click(cx.listener(move |view, _, _, cx| view.select(window, cx))),
            );
        }
        controls = controls.child(div().flex_1());
        controls = controls.child(
            control("provider-expand", &focus[2])
                .debug_selector(|| "provider-expand".into())
                .px_2()
                .py_1()
                .text_color(theme::muted())
                .child(if self.expanded { "Compact" } else { "Expand" })
                .on_click(cx.listener(|view, _, _, cx| {
                    view.expanded = !view.expanded;
                    cx.notify();
                })),
        );
        let mut section = div().on_key_down(move |event, window, cx| {
            if event.keystroke.key == "tab" {
                if event.keystroke.modifiers.shift { window.focus_prev(); } else { window.focus_next(); }
                cx.stop_propagation();
            }
        }).flex().flex_col().gap_3().child(projects::heading("Provider calls", self.detail.clone())).child(projects::note("Native logical calls only (includes retries and compaction); external Claude Code runtime is NOT measured. Durations: observed successful calls in integer milliseconds; p95 ≥20, p99 ≥100 successes. Rolling p99 uses the same selected window; capacity omissions and insufficient samples are gaps.")).child(controls);
        if let Some(error) = &self.error {
            section = section.child(
                projects::note(format!(
                    "{}: {error}",
                    if self.received {
                        "Stale · last successful poll"
                    } else {
                        "Metrics unavailable"
                    }
                ))
                .text_color(theme::danger()),
            );
        }
        if !self.received {
            return section.child(projects::note(if self.error.is_some() {
                "No metrics received"
            } else {
                "Asking the server"
            }));
        }
        if self.rows.is_empty() {
            return section.child(projects::note("No completed provider calls in this window"));
        }
        let mut header = div().flex().gap_2().text_xs().text_color(theme::faint());
        for (label, width) in [
            ("Provider / model / effort", 0.),
            ("Calls", 44.),
            ("/ min", 52.),
            ("Errors", 52.),
            ("p50", 48.),
            ("p95", 48.),
            ("p99", 48.),
        ] {
            header = header.child(cell(label.into(), width));
        }
        header = header.child(
            div()
                .w(px(if self.expanded { 240. } else { 110. }))
                .child(format!("Rolling {} p99", self.window)),
        );
        section = section.child(header);
        let top = self.top();
        for (index, row) in self.rows.iter().enumerate() {
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .py_1()
                    .border_b_1()
                    .border_color(theme::border())
                    .child({
                        let label = format!("{} / {} / {}", row.provider, row.model, row.effort);
                        let detail = format!(
                            "{label}\n{} cancelled · {} in flight · {} retries in successful calls · {}",
                            row.cancelled, row.in_flight, row.retries, if row.latency_complete { "all window durations retained" } else { "latency unavailable: sample capacity exceeded" }
                        );
                        cell(label, 0.)
                            .id(("provider-identity", index))
                            .tooltip(move |_, cx| cx.new(|_| BucketTip(detail.clone())).into())
                    })
                    .child(cell(row.calls.to_string(), 44.))
                    .child(cell(
                        row.rate
                            .map_or_else(|| "—".into(), |rate| format!("{rate:.1}")),
                        52.,
                    ))
                    .child(cell(ratio(row.errors), 52.))
                    .child(cell(duration(row.p50), 48.))
                    .child(cell(duration(row.p95), 48.))
                    .child(cell(duration(row.p99), 48.))
                    .child(self.chart(row, index, top)),
            );
        }
        section.child(projects::note(format!("Shared scale: 0–{} · one endpoint per minute · gaps: fewer than 100 successes or sample capacity exceeded · startup exposure may be partial · resets on server restart", duration(Some(top)))))
    }
}
fn control(id: impl Into<gpui::ElementId>, focus: &gpui::FocusHandle) -> gpui::Stateful<Div> {
    let clicked = focus.clone();
    div()
        .id(id)
        .track_focus(focus)
        .tab_index(0)
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, _| {
            clicked.focus(window);
        })
        .cursor_pointer()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus(|style| style.border_color(theme::accent()))
}

fn cell(text: String, width: f32) -> Div {
    div()
        .min_w_0()
        .when(width > 0., |d| d.w(px(width)).flex_none())
        .when(width == 0., gpui::Styled::flex_1)
        .truncate()
        .child(text)
}
fn ratio(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{:.1}%", v * 100.))
}
fn duration(value: Option<u64>) -> String {
    value.map_or_else(
        || "—".into(),
        |ms| {
            if ms < 1000 {
                return format!("{ms}ms");
            }
            let fraction = ms % 1000;
            if fraction == 0 {
                format!("{}s", ms / 1000)
            } else {
                format!("{}.{:03}", ms / 1000, fraction)
                    .trim_end_matches('0')
                    .to_owned()
                    + "s"
            }
        },
    )
}
struct BucketTip(String);
impl Render for BucketTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .bg(theme::ground())
            .text_xs()
            .child(self.0.clone())
    }
}

fn project(
    row: &ev_client::provider_metrics::ProviderMetricRow,
    observed: u64,
    window: u64,
) -> Row {
    Row {
        provider: row.provider.clone(), model: row.model.clone(), effort: row.effort.clone(),
        calls: row.calls, cancelled: row.cancelled, in_flight: row.in_flight, retries: row.retries,
        rate: rate(row.calls, observed), errors: (row.calls > 0).then(|| row.errors as f64 / row.calls as f64),
        p50: row.p50_ms, p95: row.p95_ms, p99: row.p99_ms,
        latency_complete: row.latency_complete,
        points: row.points.iter().map(|p| Point {
            label: format!("{} · rolling {}s (endpoint-window, endpoint] · {}s observed · {} successes · {} · p99 {}", p.at, window, p.observed_seconds, p.successes,
                if !p.latency_complete { "sample capacity exceeded" } else if p.successes < 100 { "insufficient successes (needs 100)" } else { "all durations retained" }, duration(p.p99_ms)),
            p99_ms: p.p99_ms,
        }).collect(),
    }
}
fn rate(calls: u64, observed: u64) -> Option<f64> {
    (observed > 0).then(|| calls as f64 * 60. / observed as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view() -> ProviderMetrics {
        ProviderMetrics::detached(ev_client::Client::new(
            ev_client::Endpoint::Socket("/nonexistent".into()),
            "test",
        ))
    }
    #[gpui::test]
    fn controls_take_mouse_focus_then_tab_and_activate(cx: &mut gpui::TestAppContext) {
        let (entity, cx) = cx.add_window_view(|_, _| view());
        cx.run_until_parked();
        let start = cx.debug_bounds("provider-window-15m").unwrap();
        cx.simulate_click(start.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(entity.read(cx).controls.as_ref().unwrap()[0].is_focused(window));
        });
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(entity.read(cx).controls.as_ref().unwrap()[1].is_focused(window));
        });
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        cx.run_until_parked();
        assert_eq!(entity.read_with(cx, |view, _| view.window), "1h");
        let expand = cx.debug_bounds("provider-expand").unwrap();
        cx.simulate_click(expand.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(entity.read_with(cx, |view, _| view.expanded));
        cx.simulate_keystrokes("space");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("space").unwrap(),
        });
        cx.run_until_parked();
        assert!(!entity.read_with(cx, |view, _| view.expanded));
    }

    #[gpui::test]
    fn observed_zero_has_a_tick_while_missing_point_stays_blank(cx: &mut gpui::TestAppContext) {
        let (_entity, cx) = cx.add_window_view(|_, _| {
            let mut view = view();
            view.received = true;
            view.rows.push(Row {
                points: vec![
                    Point::default(),
                    Point {
                        p99_ms: Some(0),
                        ..Default::default()
                    },
                    Point {
                        p99_ms: Some(39),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            });
            view
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("provider-bar-0-0").is_none());
        let zero = cx.debug_bounds("provider-bar-0-1").unwrap();
        let positive = cx.debug_bounds("provider-bar-0-2").unwrap();
        assert_eq!(zero.size.height, px(2.));
        assert!(positive.size.height > zero.size.height);
    }

    #[gpui::test]
    fn window_selection_clears_old_data_and_updates_existing_worker(cx: &mut gpui::TestAppContext) {
        let entity = cx.new(|_| view());
        entity.update(cx, |view, cx| {
            let selection = std::sync::Arc::new(std::sync::Mutex::new("15m"));
            view.select_window = Some(selection.clone());
            view.received = true;
            view.rows.push(Row::default());
            view.select("1h", cx);
            assert_eq!(*selection.lock().unwrap(), "1h");
            assert!(view.rows.is_empty());
            assert!(!view.received);
            view.accept(feed::ProviderMetricsUpdate {
                window: "15m",
                result: Ok(ev_client::ProviderMetrics::default()),
            });
            assert!(!view.received);
        });
    }
    #[test]
    fn projection_preserves_exact_milliseconds_and_missing_points() {
        let row = ev_client::ProviderMetricRow {
            calls: 3,
            errors: 1,
            p50_ms: Some(39),
            points: vec![
                ev_client::ProviderMetricPoint {
                    p99_ms: Some(39),
                    successes: 100,
                    latency_complete: true,
                    ..Default::default()
                },
                ev_client::ProviderMetricPoint::default(),
            ],
            ..Default::default()
        };
        let row = project(&row, 10, 900);
        assert_eq!(row.rate, Some(18.));
        assert_eq!(row.errors, Some(1. / 3.));
        assert_eq!(row.p50, Some(39));
        assert_eq!(row.points[0].p99_ms, Some(39));
        assert_eq!(row.points[1].p99_ms, None);
        assert_eq!(duration(Some(39)), "39ms");
        assert_eq!(duration(Some(1039)), "1.039s");
        assert_eq!(duration(Some(1200)), "1.2s");
        assert_eq!(duration(Some(1000)), "1s");
    }
    #[test]
    fn late_window_is_ignored_and_transient_error_preserves_snapshot() {
        let mut view = view();
        view.accept(feed::ProviderMetricsUpdate {
            window: "15m",
            result: Ok(ev_client::ProviderMetrics::default()),
        });
        view.accept(feed::ProviderMetricsUpdate {
            window: "15m",
            result: Err(ev_client::Error::Invalid("offline".into())),
        });
        assert!(view.received && view.error.is_some());
        view.window = "1h";
        view.accept(feed::ProviderMetricsUpdate {
            window: "15m",
            result: Ok(ev_client::ProviderMetrics::default()),
        });
        assert!(view.error.is_some());
    }
}
