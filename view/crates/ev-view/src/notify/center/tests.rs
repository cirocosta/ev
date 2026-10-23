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
        let mut notifications = crate::notify::fixture(count);
        for n in &mut notifications {
            n.read = false;
        }
        let inbox = inbox(cx, notifications);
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

#[gpui::test]
fn read_notifications_leave_the_list_and_empty_day_groups(cx: &mut TestAppContext) {
    let mut current = finished();
    current.updated = chrono::Utc::now().fixed_offset();
    let mut read = current.clone();
    read.id = "read-yesterday".into();
    read.read = true;
    read.updated -= chrono::Duration::days(2);
    let inbox = inbox(cx, vec![current, read]);
    inbox.read_with(cx, |inbox, _| {
        assert_eq!(
            Center::layout(inbox),
            vec![
                Row::Label("Today"),
                Row::Card(("layout-machine".into(), "finished-layout".into()))
            ]
        );
    });
}

#[gpui::test]
fn marking_all_read_clears_short_and_virtualized_lists(cx: &mut TestAppContext) {
    for count in [1, WHOLE + 8] {
        let notifications = (0..count)
            .map(|i| {
                let mut n = finished();
                n.id = format!("finished-{i}");
                n
            })
            .collect();
        let inbox = inbox(cx, notifications);
        let (center, cx) = cx.add_window_view(|_, cx| Center::new(inbox.clone(), cx));
        draw_center(cx);
        let read_all = cx
            .debug_bounds("notification-read-all")
            .expect("mark all read rendered");
        cx.simulate_click(read_all.center(), gpui::Modifiers::default());
        draw_center(cx);
        assert!(cx.debug_bounds("notifications-caught-up").is_some());
        center.read_with(cx, |center, _| assert_eq!(center.rows, Vec::<Row>::new()));
        inbox.read_with(cx, |inbox, _| assert_eq!(inbox.all().count(), count));
    }
}

#[gpui::test]
fn quiet_notifications_can_be_cleared_without_badging_the_bell(cx: &mut TestAppContext) {
    let mut n = finished();
    n.level = "quiet".into();
    let inbox = inbox(cx, vec![n]);
    inbox.read_with(cx, |inbox, _| assert_eq!(inbox.unread(), 0));
    let (center, cx) = cx.add_window_view(|_, cx| Center::new(inbox.clone(), cx));
    draw_center(cx);
    let read_all = cx
        .debug_bounds("notification-read-all")
        .expect("quiet item can be cleared");
    cx.simulate_click(read_all.center(), gpui::Modifiers::default());
    draw_center(cx);
    center.read_with(cx, |center, _| assert_eq!(center.rows, Vec::<Row>::new()));
    assert!(cx.debug_bounds("notifications-caught-up").is_some());
}

struct FeedbackView {
    toasts: Entity<crate::notify::Toasts>,
    center: Entity<Center>,
}

impl Render for FeedbackView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(self.toasts.clone())
            .child(self.center.clone())
    }
}

#[gpui::test]
fn clicking_local_toast_keeps_full_detail_until_marked_read(cx: &mut TestAppContext) {
    let inbox = inbox(cx, Vec::new());
    inbox.update(cx, |inbox, _| inbox.open = false);
    let center = cx.new(|cx| Center::new(inbox.clone(), cx));
    let toasts = cx.new(|cx| crate::notify::Toasts::new(inbox.clone(), cx));
    let (_, cx) = cx.add_window_view(|_, _| FeedbackView {
        toasts,
        center: center.clone(),
    });
    inbox.update(cx, |inbox, cx| {
        inbox.report(
            "failed",
            "Deletion blocked",
            "Archive the parent first".into(),
            cx,
        );
    });
    draw_center(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    draw_center(cx);
    let toast = cx
        .debug_bounds("notification-toast")
        .expect("feedback toast rendered");
    cx.simulate_click(toast.center(), gpui::Modifiers::default());
    draw_center(cx);
    inbox.read_with(cx, |inbox, _| assert!(inbox.open));
    center.read_with(cx, |center, _| {
        assert_eq!(center.rows.len(), 2, "full local detail stays visible");
    });
    inbox.update(cx, Inbox::read_all);
    draw_center(cx);
    center.read_with(cx, |center, _| assert_eq!(center.rows, Vec::<Row>::new()));
}

#[gpui::test]
fn only_waiting_question_forms_require_explicit_session_navigation(cx: &mut TestAppContext) {
    for completed in [false, true] {
        let mut n = finished();
        n.kind = "question".into();
        n.detail.clear();
        n.question = Some(serde_json::from_value(serde_json::json!({
            "id":"q", "call_id":"call", "questions":[{"question":"Which store?", "options":[{"title":"Local"}, {"title":"Remote"}]}]
        })).unwrap());
        if completed {
            n.done = "Answered".into();
        }
        let inbox = inbox(cx, vec![n.clone()]);
        let (_, cx) = cx.add_window_view(|_, _| CardView {
            inbox: inbox.clone(),
            notification: n,
        });
        draw_center(cx);
        let card = cx.debug_bounds("card").unwrap();
        cx.simulate_click(
            gpui::point(card.left() + px(60.), card.top() + px(14.)),
            gpui::Modifiers::default(),
        );
        inbox.read_with(cx, |inbox, _| {
            assert_eq!(
                inbox
                    .get(&("layout-machine".into(), "finished-layout".into()))
                    .unwrap()
                    .read,
                completed
            );
            assert_eq!(inbox.open, !completed);
        });
        if !completed {
            let open = cx
                .debug_bounds("center-open/layout-machine/finished-layout")
                .unwrap();
            cx.simulate_click(open.center(), gpui::Modifiers::default());
            inbox.read_with(cx, |inbox, _| assert!(!inbox.open));
        }
    }
}

#[test]
fn metadata_keeps_project_and_machine() {
    assert_eq!(
        place("layout-machine", &finished()),
        "example/layout-project · layout-machine"
    );
}
