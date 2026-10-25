//! Server-owned provider call metrics. No journal reconstruction or client samples.
// display ratios and approximate durations need no exact wide-integer precision.
#![allow(clippy::cast_precision_loss)]

use crate::{feed, projects, theme};
use gpui::{
    Context, Div, IntoElement, ParentElement, Render, Styled, Task, Window, div, prelude::*, px,
    relative,
};

#[derive(Clone, Copy, Default, PartialEq)]
enum Trend {
    #[default]
    Rate,
    Errors,
    Median,
}
impl Trend {
    fn label(self) -> &'static str {
        match self {
            Self::Rate => "Rate",
            Self::Errors => "Errors",
            Self::Median => "Median duration",
        }
    }
}

#[derive(Clone, Default)]
struct Bucket {
    label: String,
    rate: Option<f64>,
    errors: Option<f64>,
    median: Option<f64>,
}
impl Bucket {
    fn value(&self, trend: Trend) -> Option<f64> {
        match trend {
            Trend::Rate => self.rate,
            Trend::Errors => self.errors,
            Trend::Median => self.median,
        }
    }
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
    p50: Option<f64>,
    p95: Option<f64>,
    p99: Option<f64>,
    buckets: Vec<Bucket>,
}

pub(super) struct ProviderMetrics {
    client: ev_client::Client,
    window: &'static str,
    trend: Trend,
    expanded: bool,
    rows: Vec<Row>,
    detail: String,
    error: Option<String>,
    received: bool,
    unsupported: bool,
    select_window: Option<std::sync::Arc<std::sync::Mutex<&'static str>>>,
    poll: Task<()>,
    controls: Option<[gpui::FocusHandle; 6]>,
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
            trend: Trend::Rate,
            expanded: false,
            rows: Vec::new(),
            detail: String::new(),
            error: None,
            received: false,
            unsupported: false,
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
        self.unsupported = false;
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
        self.unsupported = false;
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
                    .map(|row| project(row, snapshot.observed_seconds))
                    .collect();
                self.detail = format!(
                    "{}s observed · {}s window · {} dropped series calls",
                    snapshot.observed_seconds,
                    snapshot.window_seconds,
                    snapshot.dropped_series_calls
                );
                self.received = true;
                self.error = None;
                self.unsupported = false;
            }
            Err(ev_client::Error::Refused { status: 404, .. }) => {
                self.unsupported = true;
                self.rows.clear();
                self.received = false;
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
            p50: Some(4.2 + index as f64),
            p95: Some(12.5),
            p99: Some(21.),
            buckets: (0..30)
                .map(|i| {
                    let rate = f64::from(i % 7 + 2) * (index + 1) as f64;
                    Bucket {
                        label: format!(
                            "Synthetic bucket {i} · {rate:.1} calls/min · 2.5% errors · median 4.2s"
                        ),
                        rate: Some(rate),
                        errors: Some(0.025),
                        median: Some(4.2),
                    }
                })
                .collect(),
        })
        .collect();
    }
    fn top(&self) -> f64 {
        self.rows
            .iter()
            .flat_map(|r| &r.buckets)
            .filter_map(|b| b.value(self.trend))
            .fold(
                if self.trend == Trend::Errors {
                    1.
                } else {
                    0.001
                },
                f64::max,
            )
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "normalized chart heights use subpixel precision"
    )]
    fn chart(&self, row: &Row, index: usize, top: f64) -> Div {
        let mut chart = div()
            .w(px(if self.expanded { 240. } else { 110. }))
            .h(px(if self.expanded { 64. } else { 22. }))
            .flex_none()
            .flex()
            .items_end()
            .border_b_1()
            .border_color(theme::border());
        for (i, bucket) in row.buckets.iter().enumerate() {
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
                    .children(bucket.value(self.trend).map(|value| {
                        div()
                            .debug_selector(move || format!("provider-bar-{index}-{i}"))
                            .w_full()
                            .when(value <= 0., |bar| bar.h(px(2.)))
                            .when(value > 0., |bar| {
                                bar.h(relative((value / top).clamp(0., 1.) as f32))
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
        for (index, trend) in [Trend::Rate, Trend::Errors, Trend::Median]
            .into_iter()
            .enumerate()
        {
            controls = controls.child(
                control(
                    gpui::ElementId::Name(format!("provider-trend-{}", trend.label()).into()),
                    &focus[index + 2],
                )
                .debug_selector(move || format!("provider-trend-{}", trend.label()))
                .px_2()
                .py_1()
                .rounded_md()
                .text_color(if self.trend == trend {
                    theme::text()
                } else {
                    theme::faint()
                })
                .hover(|s| s.bg(theme::hover()))
                .child(trend.label())
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.trend = trend;
                    cx.notify();
                })),
            );
        }
        controls = controls.child(
            control("provider-expand", &focus[5])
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
        }).flex().flex_col().gap_3().child(projects::heading("Provider calls", self.detail.clone())).child(projects::note("Native logical calls only (includes retries and compaction); external Claude Code runtime is NOT measured. Durations: successful calls, approximate fixed histogram; p95 ≥20, p99 ≥100 successes.")).child(controls);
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
        if self.unsupported {
            return section.child(projects::note(
                "This server does not support provider metrics",
            ));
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
                .child("Trend · shared axes"),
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
                            "{label}\n{} cancelled · {} in flight · {} retries in successful calls",
                            row.cancelled, row.in_flight, row.retries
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
        section.child(projects::note(format!("Shared scale: 0–{} · ticks show observed zero; gaps mean unavailable samples · resets on server restart", match self.trend { Trend::Rate => format!("{top:.1} calls/min"), Trend::Errors => format!("{:.0}% errors", top * 100.), Trend::Median => format!("{top:.2}s") })))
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
fn duration(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.2}s"))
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

fn project(row: &ev_client::provider_metrics::ProviderMetricRow, observed: u64) -> Row {
    let share = |errors: u64, calls: u64| (calls > 0).then(|| errors as f64 / calls as f64);
    Row {
        provider: row.provider.clone(), model: row.model.clone(), effort: row.effort.clone(),
        calls: row.calls, cancelled: row.cancelled, in_flight: row.in_flight, retries: row.retries,
        rate: rate(row.calls, observed), errors: share(row.errors, row.calls),
        p50: row.p50_ms.map(seconds), p95: row.p95_ms.map(seconds), p99: row.p99_ms.map(seconds),
        buckets: row.buckets.iter().map(|b| {
            let rate = rate(b.calls, b.observed_seconds);
            let errors = (b.observed_seconds > 0).then(|| share(b.errors, b.calls)).flatten();
            let median = (b.observed_seconds > 0).then(|| b.p50_ms.map(seconds)).flatten();
            Bucket { label: format!("{} · {}s observed · {} calls · {} errors · {} cancelled · {} calls/min · {} errors · median {}", b.start, b.observed_seconds, b.calls, b.errors, b.cancelled, rate.map_or_else(|| "unobserved".into(), |v| format!("{v:.2}")), ratio(errors), duration(median)), rate, errors, median }
        }).collect(),
    }
}
fn seconds(ms: u64) -> f64 {
    ms as f64 / 1000.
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
        for _ in 0..2 {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
        cx.simulate_keystrokes("space");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("space").unwrap(),
        });
        cx.run_until_parked();
        assert!(entity.read_with(cx, |view, _| view.trend == Trend::Errors));
        cx.simulate_keystrokes("shift-tab");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        cx.run_until_parked();
        assert!(entity.read_with(cx, |view, _| view.trend == Trend::Rate));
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
    fn observed_zero_has_a_tick_while_missing_bucket_stays_blank(cx: &mut gpui::TestAppContext) {
        let (entity, cx) = cx.add_window_view(|_, _| {
            let mut view = view();
            view.received = true;
            view.rows.push(Row {
                buckets: vec![
                    Bucket::default(),
                    Bucket {
                        rate: Some(0.),
                        errors: Some(0.),
                        ..Bucket::default()
                    },
                    Bucket {
                        rate: Some(4.),
                        errors: Some(0.5),
                        ..Bucket::default()
                    },
                ],
                ..Row::default()
            });
            view
        });
        for trend in [Trend::Rate, Trend::Errors] {
            entity.update(cx, |view, cx| {
                view.trend = trend;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("provider-bar-0-0").is_none());
            let zero = cx.debug_bounds("provider-bar-0-1").unwrap();
            let positive = cx.debug_bounds("provider-bar-0-2").unwrap();
            assert_eq!(zero.size.height, px(2.));
            assert!(positive.size.height > zero.size.height);
        }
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
    fn projection_uses_actual_exposure_and_preserves_missing_quantiles() {
        let row = ev_client::provider_metrics::ProviderMetricRow {
            calls: 3,
            errors: 1,
            buckets: vec![
                ev_client::provider_metrics::ProviderMetricBucket {
                    calls: 3,
                    observed_seconds: 10,
                    ..Default::default()
                },
                ev_client::ProviderMetricBucket::default(),
            ],
            ..Default::default()
        };
        let row = project(&row, 10);
        assert_eq!(row.rate, Some(18.));
        assert_eq!(row.errors, Some(1. / 3.));
        assert_eq!(row.p99, None);
        assert_eq!(row.buckets[0].rate, Some(18.));
        assert_eq!(row.buckets[1].value(Trend::Rate), None);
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
