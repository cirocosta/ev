//! Quiet, source-linked AI milestones; the transcript remains the only data source.
use super::*;

const RECENT: usize = 4;
pub(crate) const HISTORY: &str = "Timeline expanded";

pub(crate) fn render(
    label: &ev_client::Label,
    transcript: &Transcript,
    expanded: bool,
    view: &Entity<SessionView>,
) -> Option<AnyElement> {
    let entries = super::recent_milestones(label, expanded);
    if entries.is_empty() {
        return None;
    }
    let mut section = div()
        .debug_selector(|| "milestones".into())
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .mb_3()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::muted())
                        .font_weight(FontWeight::MEDIUM)
                        .child("Timeline"),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(theme::faint())
                        .child("Newest first"),
                ),
        );
    let count = entries.len();
    for (index, milestone) in entries.into_iter().enumerate() {
        section = section.child(row(
            milestone,
            transcript.source(milestone.seq),
            index,
            index == 0,
            index + 1 == count,
            view,
        ));
    }
    if label.timeline.len() > RECENT {
        let view = view.clone();
        section = section.child(
            clickable("timeline-expand")
                .debug_selector(|| "timeline-expand".into())
                .mt_2()
                .py_1()
                .text_xs()
                .text_color(theme::muted())
                .hover(|row| row.text_color(theme::text()))
                .on_click(move |_, _, cx| {
                    view.update(cx, |v, cx| v.toggle_section(HISTORY, cx));
                })
                .child(if expanded {
                    "Show recent milestones".to_string()
                } else if label.timeline.len() == RECENT + 1 {
                    "Show 1 earlier milestone".to_string()
                } else {
                    format!("Show {} earlier milestones", label.timeline.len() - RECENT)
                }),
        );
    }
    Some(
        section
            .child(
                div()
                    .mt_3()
                    .text_size(px(10.))
                    .text_color(theme::faint())
                    .child("AI-generated · updates with summary"),
            )
            .into_any_element(),
    )
}

fn row(
    m: &ev_protocol::Milestone,
    target: Option<(usize, usize)>,
    index: usize,
    first: bool,
    last: bool,
    view: &Entity<SessionView>,
) -> AnyElement {
    let view = view.clone();
    let tooltip = theme::local(m.time, "%A, %B %-d, %Y at %H:%M:%S %Z");
    let content = div()
        .min_w_0()
        .flex_1()
        .whitespace_normal()
        .pb_4()
        .child(
            div()
                .id(ElementId::Name(format!("milestone-time-{}", m.id).into()))
                .text_xs()
                .text_color(theme::faint())
                .tooltip(move |_, cx| cx.new(|_| MilestoneTime(tooltip.clone())).into())
                .child(theme::local(m.time, "%b %-d · %H:%M")),
        )
        .child(
            div()
                .mt_1()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child(m.title.clone()),
        )
        .when(!m.detail.is_empty(), |d| {
            d.child(
                div()
                    .mt_1()
                    .text_size(px(12.))
                    .text_color(theme::muted())
                    .child(m.detail.clone()),
            )
        });
    clickable(ElementId::Name(format!("milestone-{}", m.id).into()))
        .debug_selector(move || format!("timeline-row-{index}"))
        .group("milestone")
        .flex()
        .min_w_0()
        .rounded_md()
        .when(target.is_none(), Styled::cursor_default)
        .when_some(target, |d, key| {
            d.hover(|d| d.bg(theme::hover()))
                .on_click(move |_, _, cx| view.update(cx, |v, cx| v.reveal(key, cx)))
        })
        .child(
            div()
                .relative()
                .w(px(16.))
                .flex_none()
                .mr_2()
                .child(
                    div()
                        .absolute()
                        .left(px(5.))
                        .top(if first { px(8.) } else { px(0.) })
                        .bottom_0()
                        .w(px(1.))
                        .bg(theme::border())
                        .when(last, |d| d.bottom_auto().h(px(8.)))
                        .when(first && last, Styled::invisible),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(2.))
                        .top(px(5.))
                        .size(px(7.))
                        .rounded_full()
                        .bg(theme::faint()),
                ),
        )
        .child(content)
        .children(target.map(|_| {
            div()
                .flex_none()
                .w(px(14.))
                .pt_1()
                .opacity(0.)
                .group_hover("milestone", |d| d.opacity(1.))
                .child(icons::icon(Icon::ChevronRight, 12., theme::faint()))
        }))
        .into_any_element()
}

struct MilestoneTime(String);
impl Render for MilestoneTime {
    fn render(
        &mut self,
        _: &mut ev_gui::Window,
        _: &mut ev_gui::Context<Self>,
    ) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme::raised())
            .text_xs()
            .text_color(theme::text())
            .child(self.0.clone())
    }
}
