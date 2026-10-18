//! The timeline strip: one turn laid out in time, with a lane for the
//! model, one for this machine's tools, and one per machine that ran a
//! subagent.

use ev_protocol::{Item, Time, Turn};
use gpui::{
    AnyElement, Div, ElementId, Entity, IntoElement, ParentElement, Styled, div, prelude::*, px,
    relative,
};

use crate::cards::clickable;
use crate::session::SessionView;
use crate::summary::{Activity, stretches};
use crate::theme;

#[derive(Debug, Clone, PartialEq)]
pub struct Lane {
    pub name: String,
    pub bars: Vec<Bar>,
}

/// A stretch of a lane, in milliseconds from the start of the turn.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub start: i64,
    pub end: i64,
    pub label: String,
    /// The turn item the bar stands for, to scroll to on click.
    pub item: Option<usize>,
}

/// The lanes of a turn and its length in milliseconds.
pub fn lanes(turn: &Turn, now: Time) -> (Vec<Lane>, i64) {
    let end = turn.end.as_ref().map_or(now, |(time, _)| *time);
    let at = |time: Time| (time - turn.start).num_milliseconds().max(0);
    let mut tools = Lane {
        name: "tools".into(),
        bars: Vec::new(),
    };
    let mut machines: Vec<Lane> = Vec::new();
    let mut busy = Vec::new();
    for (index, item) in turn.items.iter().enumerate() {
        let Item::Tool(tool) = item else { continue };
        let finished = tool.result.as_ref().map_or(end, |r| r.time).min(end);
        busy.push((tool.time, finished));
        let bar = Bar {
            start: at(tool.time),
            end: at(finished),
            label: format!("{} {}", tool.call.name, crate::tools::hint(&tool.call)),
            item: Some(index),
        };
        match &tool.child {
            Some(child) => {
                let name = if child.machine.is_empty() {
                    "subagent".to_string()
                } else {
                    child.machine.clone()
                };
                match machines.iter_mut().find(|lane| lane.name == name) {
                    Some(lane) => lane.bars.push(bar),
                    None => machines.push(Lane {
                        name,
                        bars: vec![bar],
                    }),
                }
            }
            None => tools.bars.push(bar),
        }
    }
    let mut model = Lane {
        name: "model".into(),
        bars: Vec::new(),
    };
    let mut parts = Vec::new();
    stretches(&mut parts, turn.start, end, busy);
    let mut cursor = 0;
    for (activity, ms) in parts {
        if activity == Activity::Model {
            model.bars.push(Bar {
                start: cursor,
                end: cursor + ms,
                label: "model".into(),
                item: None,
            });
        }
        cursor += ms;
    }
    let mut lanes = vec![model];
    if !tools.bars.is_empty() {
        lanes.push(tools);
    }
    lanes.extend(machines);
    (lanes, at(end).max(1))
}

pub fn render(
    turn: &Turn,
    number: usize,
    turns: usize,
    entry: usize,
    view: &Entity<SessionView>,
) -> AnyElement {
    let (lanes, total) = lanes(turn, chrono::Utc::now().fixed_offset());
    let step = |id: &'static str, label: &'static str, delta: isize, enabled: bool| {
        let view = view.clone();
        clickable(id)
            .w(px(20.))
            .flex()
            .justify_center()
            .rounded_md()
            .text_color(if enabled {
                theme::muted()
            } else {
                theme::border()
            })
            .when(enabled, |button| {
                button
                    .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
                    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.step_turn(delta, cx)))
            })
            .child(label)
    };
    let header = div()
        .flex()
        .items_center()
        .text_xs()
        .text_color(theme::muted())
        .child(step("turn-back", "◂", -1, number > 1))
        .child(div().mx_1().child(format!("Turn {number} of {turns}")))
        .child(step("turn-next", "▸", 1, number < turns))
        .child(
            div()
                .ml_auto()
                .text_color(theme::faint())
                .child(theme::duration(total)),
        );
    let strip = div()
        .w_full()
        .max_w(px(theme::MEASURE))
        .flex()
        .flex_col()
        .gap_1p5()
        .px_3()
        .py_2p5()
        .rounded_lg()
        .bg(theme::panel())
        .child(header)
        .children(
            lanes
                .iter()
                .enumerate()
                .map(|(index, lane)| render_lane(lane, total, entry, index, view)),
        );
    div()
        .flex()
        .justify_center()
        .px_8()
        .pt_2()
        .pb_1()
        .child(strip)
        .into_any_element()
}

#[allow(clippy::cast_precision_loss)] // a position on a strip needs no precision
fn share(part: i64, total: i64) -> f32 {
    part as f32 / total as f32
}

fn render_lane(
    lane: &Lane,
    total: i64,
    entry: usize,
    lane_index: usize,
    view: &Entity<SessionView>,
) -> Div {
    let model = lane.name == "model";
    let color = if model { theme::model() } else { theme::tool() };
    let track = div()
        .relative()
        .flex_1()
        .h(px(16.))
        .rounded_md()
        .bg(theme::hover())
        .children(lane.bars.iter().enumerate().map(|(index, bar)| {
            let width = share((bar.end - bar.start).max(total / 300), total);
            let mut element = div()
                .id(ElementId::NamedInteger(
                    format!("bar-{lane_index}").into(),
                    index as u64,
                ))
                .absolute()
                .top_0()
                .h_full()
                .left(relative(share(bar.start, total)))
                .w(relative(width))
                .rounded_md()
                .bg(color)
                .overflow_hidden()
                .px_1p5()
                .text_xs()
                .line_height(px(16.))
                .text_color(theme::text())
                .whitespace_nowrap();
            // a label only where it fits; narrow bars say nothing.
            if !model && width > 0.16 {
                element = element.child(bar.label.clone());
            }
            if let Some(item) = bar.item {
                let view = view.clone();
                element = element
                    .cursor_pointer()
                    .hover(|b| b.opacity(0.8))
                    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.reveal((entry, item), cx)));
            }
            element
        }));
    div()
        .flex()
        .items_center()
        .child(
            div()
                .w(px(76.))
                .flex_none()
                .truncate()
                .text_xs()
                .text_color(theme::faint())
                .child(lane.name.clone()),
        )
        .child(track)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{Event, Transcript};

    fn turn(name: &str) -> Turn {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let events: Vec<Event> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        Transcript::from_events(&events)
            .turns()
            .next()
            .unwrap()
            .clone()
    }

    #[test]
    fn subagents_get_a_lane_per_machine() {
        let t = turn("subagent");
        let (lanes, total) = lanes(&t, t.start);
        let names: Vec<_> = lanes.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["model", "tools", "xps"]);
        assert_eq!(
            lanes[1].bars[0].item,
            Some(1),
            "the machines call is item 1"
        );
        assert!(lanes[2].bars[0].label.starts_with("subagent xps"));
        assert!((12_000..13_000).contains(&total));
        let model: i64 = lanes[0].bars.iter().map(|b| b.end - b.start).sum();
        let tools: i64 = lanes[1..]
            .iter()
            .flat_map(|l| &l.bars)
            .map(|b| b.end - b.start)
            .sum();
        assert_eq!(
            model + tools,
            total,
            "sequential calls split the turn exactly"
        );
    }
}
