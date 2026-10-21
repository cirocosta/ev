use super::*;
use gpui::{AppContext, TestAppContext, VisualTestContext};

fn finished() -> Notification {
    let mut n = crate::notify::fixture(3).remove(2);
    n.id = "finished-layout".into();
    n.title = "Finished".into();
    n.detail = "A very long result that must not push the metadata out of the row. ".repeat(100);
    n.target.repo = "github.com/example/layout-project".into();
    n.read = false;
    n
}

fn inbox(cx: &mut TestAppContext, notifications: Vec<Notification>) -> Entity<Inbox> {
    cx.new(|_| {
        let mut inbox = Inbox::new();
        inbox.open = true;
        inbox.insert(
            "layout-machine",
            ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-center-layout.sock".into()),
                "center-layout-test",
            ),
            notifications,
        );
        inbox
    })
}

struct CardView {
    inbox: Entity<Inbox>,
    notification: Notification,
}

impl Render for CardView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key = ("layout-machine".into(), self.notification.id.clone());
        div()
            .debug_selector(|| "card".into())
            .w(px(WIDTH - 22.))
            .font_family(theme::SANS)
            .child(card(
                &key,
                &self.notification,
                self.inbox.read(cx),
                &self.inbox,
                self.notification.updated,
            ))
    }
}

fn card_height(cx: &mut TestAppContext, notification: Notification) -> Pixels {
    let inbox = inbox(cx, vec![notification.clone()]);
    let (_, cx) = cx.add_window_view(|_, _| CardView {
        inbox,
        notification,
    });
    draw_center(cx);
    cx.debug_bounds("card").expect("card rendered").size.height
}

#[gpui::test]
fn ordinary_finished_row_stays_at_most_66_logical_pixels(cx: &mut TestAppContext) {
    for read in [false, true] {
        let mut n = finished();
        n.read = read;
        let height = card_height(cx, n);
        assert!(height > px(0.));
        assert!(
            height <= px(66.),
            "finished row is {height:?} tall (read={read})"
        );
    }
}

#[gpui::test]
fn action_rows_are_not_forced_into_the_compact_height(cx: &mut TestAppContext) {
    let mut n = finished();
    n.kind = "approval".into();
    n.actions = vec![ev_client::Action {
        id: "approve".into(),
        label: "Approve".into(),
        effect: "approve".into(),
        primary: true,
        ..Default::default()
    }];
    let height = card_height(cx, n);
    assert!(height > px(66.), "action row was squeezed to {height:?}");
}

fn draw_center(cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(800.), px(700.)));
    cx.update(|window, cx| window.draw(cx).clear());
}

#[gpui::test]
fn short_center_renders_finished_cards(cx: &mut TestAppContext) {
    let inbox = inbox(cx, vec![finished()]);
    let (center, cx) = cx.add_window_view(|_, cx| Center::new(inbox, cx));
    draw_center(cx);
    center.update(cx, |center, _| {
        assert_eq!(
            center
                .rows
                .iter()
                .filter(|r| matches!(r, Row::Card(_)))
                .count(),
            1
        );
        assert_eq!(center.list.item_count(), 0);
    });
}

#[gpui::test]
fn virtualized_center_measures_compact_finished_rows(cx: &mut TestAppContext) {
    let notifications = (0..WHOLE + 8)
        .map(|i| {
            let mut n = finished();
            n.id = format!("finished-{i:03}");
            n
        })
        .collect();
    let inbox = inbox(cx, notifications);
    let (center, cx) = cx.add_window_view(|_, cx| Center::new(inbox, cx));
    draw_center(cx);
    center.update(cx, |center, _| {
        assert_eq!(center.list.item_count(), WHOLE + 9);
        let first = center
            .list
            .bounds_for_item(1)
            .expect("first card is rendered");
        assert!(first.size.height > px(8.));
        assert!(
            first.size.height <= px(68.),
            "virtual row including 2px gap: {first:?}"
        );
    });
}

#[gpui::test]
fn local_feedback_wraps_in_short_and_virtualized_centers(cx: &mut TestAppContext) {
    for count in [0, WHOLE] {
        let inbox = inbox(cx, crate::notify::fixture(count));
        let key = inbox.update(cx, |inbox, cx| {
            inbox.report("failed", "Could not delete sessions",
                "Archive every subagent before deleting this tree. Save or explicitly discard file drafts before retrying.".into(), cx);
            let (_, n) = inbox.all().next().unwrap();
            assert_eq!(place("", n), "This window");
            (String::new(), n.id.clone())
        });
        let (center, cx) = cx.add_window_view(|_, cx| Center::new(inbox.clone(), cx));
        draw_center(cx);
        center.update(cx, |center, _| {
            assert!(center.rows.contains(&Row::Card(key.clone())));
            if count > 0 {
                assert!(center.list.item_count() > WHOLE);
                let bounds = center
                    .list
                    .bounds_for_item(1)
                    .expect("local feedback rendered");
                assert!(bounds.size.height > px(66.), "full instructions must wrap");
            }
        });
    }
}

#[test]
fn metadata_keeps_project_and_machine() {
    assert_eq!(
        place("layout-machine", &finished()),
        "example/layout-project · layout-machine"
    );
}
