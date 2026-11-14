//! The inspector's usage rows, drawn by the real session view.
use super::*;
use serde_json::{Value, json};

/// A session of one turn, the label `observation` wrote of it, and
/// what `later` records after.
fn events(observation: &Value, later: &[Value]) -> Vec<ev_protocol::Event> {
    [
        json!({"type":"session","session":{"id":"s","cwd":"/tmp","settings":{"model":"m"}}}),
        json!({"type":"turn.start","turn_start":{"id":"t"}}),
        json!({"type":"message","message":{"role":"assistant","text":"Done."}}),
        json!({"type":"turn.end","turn_end":{"id":"t","status":"done",
            "usage":{"input_tokens":30,"output_tokens":4}}}),
        json!({"type":"observation","observation":observation}),
    ]
    .into_iter()
    .chain(later.iter().cloned())
    .enumerate()
    .map(|(i, mut v)| {
        v["seq"] = (i + 1).into();
        v["time"] = "2026-10-18T12:00:00Z".into();
        serde_json::from_value(v).unwrap()
    })
    .collect()
}

fn observation() -> Value {
    json!({"companion":ev_protocol::companion_id("s"),"exchange":"x","base":0,"through":4,
        "label":{"title":"Fixture","summary":"Recorded progress","state":"done"},"milestones":[]})
}

fn inspector(
    cx: &mut ev_gui::TestAppContext,
    events: Vec<ev_protocol::Event>,
) -> (Entity<SessionView>, &mut ev_gui::VisualTestContext) {
    let (view, cx) = cx.add_window_view(move |_, cx| {
        let mut panes = crate::layout::Panes::default();
        panes.inspector_open = true;
        panes.inspector = 220.;
        cx.set_global(panes);
        let mut view = crate::session::test_view("test", "s", cx);
        view.apply(crate::session::batch(events), cx);
        view
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(900.)));
    cx.redraw();
    (view, cx)
}

#[ev_gui::test]
fn companion_usage_follows_the_sessions_usage(cx: &mut ev_gui::TestAppContext) {
    let mut called = observation();
    called["call"] = json!({"model":"a-long-label-model-name-for-a-narrow-inspector",
        "usage":{"input_tokens":1_735_659,"output_tokens":25_330,"cost_usd":0.42}});
    let (view, cx) = inspector(cx, events(&called, &[]));
    view.read_with(cx, |view, _| {
        let state = &view.transcript.state;
        assert_eq!(state.last_seq, 5);
        // the session's own usage is its turn's.
        assert_eq!(state.usage.input_tokens, 30);
        assert_eq!(state.companion_usage.calls, 1);
    });
    let overview = cx.debug_bounds("inspector-overview").unwrap();
    let own = cx.debug_bounds("session-usage").unwrap();
    let companion = cx.debug_bounds("session-companion-usage").unwrap();
    assert!(
        companion.top() >= own.bottom(),
        "the figure follows the usage"
    );
    assert!(companion.size.height > px(0.));
    // a long model name wraps inside the column.
    assert!(companion.left() >= overview.left() - px(8.));
    assert!(companion.right() <= overview.right() + px(8.));
}

#[ev_gui::test]
fn each_model_of_several_has_a_line_of_its_own(cx: &mut ev_gui::TestAppContext) {
    let usage = json!({"input_tokens":700,"output_tokens":30});
    let mut first = observation();
    first["call"] = json!({"model":"a","usage":usage});
    let mut second = observation();
    second["exchange"] = "y".into();
    second["base"] = 4.into();
    second["through"] = 6.into();
    second["call"] = json!({"model":"b","usage":usage});
    let later = [
        json!({"type":"input","input":{"id":"i","text":"more","mode":"queue"}}),
        json!({"type":"observation","observation":second}),
    ];
    let mut heights = Vec::new();
    for later in [&[][..], &later[..]] {
        let (view, cx) = inspector(cx, events(&first, later));
        view.read_with(cx, |view, _| {
            let figure = &view.transcript.state.companion_usage;
            assert_eq!(figure.models.len(), 1 + later.len() / 2);
        });
        let figure = cx.debug_bounds("session-companion-usage").unwrap();
        heights.push(figure.size.height);
    }
    assert!(heights[1] > heights[0], "{heights:?}");
}

#[ev_gui::test]
fn a_label_without_its_call_shows_no_companion_usage(cx: &mut ev_gui::TestAppContext) {
    let (view, cx) = inspector(cx, events(&observation(), &[]));
    view.read_with(cx, |view, _| {
        assert!(view.transcript.state.label.is_some());
        assert!(view.transcript.state.companion_usage.is_empty());
    });
    assert!(cx.debug_bounds("session-usage").is_some());
    assert!(cx.debug_bounds("session-companion-usage").is_none());
}

fn lines(figure: Value) -> Vec<String> {
    let figure: ev_protocol::CompanionUsage = serde_json::from_value(figure).unwrap();
    crate::cards::companion_usage(&figure, crate::theme::tokens)
}

#[test]
fn companion_usage_names_one_model_and_lists_several() {
    assert_eq!(lines(json!({})), [] as [&str; 0]);
    let all = json!({"input_tokens":1_735_659,"output_tokens":25_330,"cost_usd":0.42});
    assert_eq!(
        lines(json!({"calls":119,"usage":all,
            "models":[{"model":"small","calls":119,"usage":all}]})),
        ["Companion usage · small · 119 calls · 1.7M in · 25.3k out · $0.4200"]
    );
    // a model whose provider reports no cost shows none, not a zero.
    let free = json!({"input_tokens":700,"output_tokens":30});
    assert_eq!(
        lines(json!({"calls":1,"usage":free,"models":[{"model":"local","calls":1,"usage":free}]})),
        ["Companion usage · local · 1 call · 700 in · 30 out"]
    );
    assert_eq!(
        lines(json!({"calls":120,
            "usage":{"input_tokens":1_736_359,"output_tokens":25_360,"cost_usd":0.42},
            "models":[{"model":"small","calls":119,"usage":all},
                {"model":"local","calls":1,"usage":free}]})),
        [
            "Companion usage · 120 calls · 1.7M in · 25.4k out · $0.4200",
            "small · 119 calls · 1.7M in · 25.3k out · $0.4200",
            "local · 1 call · 700 in · 30 out",
        ]
    );
    // an exchange from a server that named no model.
    assert_eq!(
        lines(json!({"calls":1,"usage":free,"models":[{"calls":1,"usage":free}]})),
        ["Companion usage · 1 call · 700 in · 30 out"]
    );
}
