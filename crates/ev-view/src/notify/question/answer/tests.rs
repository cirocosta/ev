use super::*;
use crate::notify::{Feed, Items};
use ev_client::{Client, Endpoint};
use ev_gui::{AppContext, Entity, Task, TestAppContext};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn question() -> Question {
    serde_json::from_value(json!({
        "id": "q", "call_id": "call", "questions": [
            {"question": "Store?", "options": [{"title": "A"}, {"title": "B"}]},
            {"question": "Features?", "multiple": true,
             "options": [{"title": "X"}, {"title": "Y"}, {"title": "Z"}]}
        ]
    }))
    .unwrap()
}

fn key() -> NotificationKey {
    ("mac".into(), "session/test".into())
}

fn inbox(cx: &mut TestAppContext, client: Client) -> Entity<Inbox> {
    cx.new(|_| {
        let mut inbox = Inbox::new();
        let mut note = crate::notify::tests::note("session/test", "waiting", 0);
        note.kind = "question".into();
        note.question = Some(question());
        inbox.feeds.push(Feed {
            machine: "mac".into(),
            client,
            items: Items {
                list: vec![note],
                synced: true,
            },
            _follow: crate::feed::NotificationFollow::default(),
            _task: Task::ready(()),
        });
        inbox
    })
}

// bounded accepts and reads keep failed assertions from stranding fixture threads.
fn server(replies: Vec<(u16, &'static str)>) -> (Client, JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "viewer",
    );
    let worker = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, body) in replies {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(err)
                        if err.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(err) => panic!("accept: {err}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse::<usize>().unwrap();
                }
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).unwrap();
            requests.push((first, serde_json::from_slice(&bytes).unwrap_or(Value::Null)));
            write!(
                stream,
                "HTTP/1.1 {status} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        requests
    });
    (client, worker)
}

fn complete(inbox: &mut Inbox, cx: &mut Context<Inbox>) {
    inbox.pick_answer(&key(), "q", 0, 1, cx);
    inbox.answer_step(&key(), "q", 1, cx);
    inbox.pick_answer(&key(), "q", 1, 2, cx);
    inbox.pick_answer(&key(), "q", 1, 0, cx);
}

#[ev_gui::test]
fn nonempty_steps_and_multiselect_send_full_answer_and_freeze(cx: &mut TestAppContext) {
    let (client, worker) = server(vec![(200, "{}")]);
    let inbox = inbox(cx, client);
    inbox.update(cx, |inbox, cx| {
        inbox.answer_step(&key(), "q", 1, cx);
        assert_eq!(inbox.answers[&key()].draft.step, 0);
        assert!(!inbox.answers[&key()].ready());
        inbox.pick_answer(&key(), "q", 0, 0, cx);
        inbox.pick_answer(&key(), "q", 0, 1, cx);
        assert_eq!(inbox.answers[&key()].draft.picks[0], vec![1]);
        inbox.answer_step(&key(), "q", 1, cx);
        inbox.answer_step(&key(), "q", 1, cx);
        assert!(!inbox.answers[&key()].draft.sending);
        inbox.pick_answer(&key(), "q", 0, 0, cx); // stale step callback
        assert_eq!(inbox.answers[&key()].draft.picks[0], vec![1]);
        inbox.pick_answer(&key(), "q", 1, 2, cx);
        inbox.pick_answer(&key(), "q", 1, 0, cx);
        inbox.pick_answer(&key(), "q", 1, 2, cx);
        assert_eq!(inbox.answers[&key()].draft.picks[1], vec![0]);
        inbox.pick_answer(&key(), "q", 1, 2, cx);
        inbox.answer_step(&key(), "q", 1, cx);
        inbox.answer_step(&key(), "q", 1, cx); // duplicate send
        inbox.pick_answer(&key(), "q", 1, 1, cx);
        assert!(inbox.answers[&key()].draft.sending);
    });
    cx.run_until_parked();
    let requests = worker.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .0
            .starts_with("POST /v1/sessions/test/commands ")
    );
    assert_eq!(
        requests[0].1,
        json!({"type":"question.answer","question":"q","answers":[
            {"options":[1]}, {"options":[0,2]}
        ]})
    );
    inbox.update(cx, |inbox, cx| {
        assert!(inbox.answers[&key()].accepted);
        assert!(inbox.answers[&key()].draft.sending);
        inbox.answer_step(&key(), "q", -1, cx);
        inbox.pick_answer(&key(), "q", 1, 1, cx);
        assert_eq!(inbox.answers[&key()].draft.step, 1);
        assert_eq!(inbox.answers[&key()].draft.picks[1], vec![0, 2]);
        inbox.feeds[0].items.list[0].done = "answered".into();
        inbox.sync_answers();
        assert!(inbox.answers.is_empty());
    });
}

#[ev_gui::test]
fn projection_replacement_and_removal_discard_drafts(cx: &mut TestAppContext) {
    let client = Client::new(Endpoint::Tcp("127.0.0.1:1".into()), "viewer");
    let inbox = inbox(cx, client);
    inbox.update(cx, |inbox, cx| {
        inbox.pick_answer(&key(), "old-id", 0, 0, cx);
        assert!(inbox.answers.is_empty());
        inbox.pick_answer(&key(), "q", 0, 1, cx);
        inbox.feeds[0].items.list[0]
            .question
            .as_mut()
            .unwrap()
            .questions[0]
            .options[1]
            .title = "Replacement".into();
        // a click before feed cleanup must still compare the entire projection.
        inbox.answer_step(&key(), "q", 1, cx);
        assert_eq!(inbox.answers[&key()].draft.step, 0);
        assert!(inbox.answers[&key()].draft.picks.iter().all(Vec::is_empty));
        inbox.pick_answer(&key(), "q", 0, 0, cx);
        inbox.feeds[0].items.list[0]
            .question
            .as_mut()
            .unwrap()
            .questions[0]
            .hint = "Changed context".into();
        inbox.sync_answers();
        assert!(inbox.answers.is_empty());
        inbox.pick_answer(&key(), "q", 0, 0, cx);
        inbox.feeds[0].items.list.clear();
        inbox.sync_answers();
        assert!(inbox.answers.is_empty());
        inbox.pick_answer(&key(), "q", 0, 0, cx);
        assert!(inbox.answers.is_empty());
    });
}

#[ev_gui::test]
fn explicit_takeover_claims_before_retrying_and_errors_retain_choices(cx: &mut TestAppContext) {
    let (client, worker) = server(vec![
        (409, r#"{"code":"not_controller","error":"another client"}"#),
        (200, "{}"),
        (500, r#"{"error":"try later"}"#),
    ]);
    let inbox = inbox(cx, client);
    inbox.update(cx, |inbox, cx| {
        complete(inbox, cx);
        inbox.answer_step(&key(), "q", 1, cx);
    });
    cx.run_until_parked();
    inbox.update(cx, |inbox, cx| {
        let response = &inbox.answers[&key()];
        assert!(response.confirm);
        assert!(response.notice.as_ref().unwrap().contains("Send again"));
        assert!(!response.draft.sending);
        assert!(!response.accepted);
        assert_eq!(response.draft.picks, vec![vec![1], vec![0, 2]]);
        inbox.answer_step(&key(), "q", 1, cx);
    });
    cx.run_until_parked();
    let requests = worker.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].1["type"], "question.answer");
    assert_eq!(requests[1].1["type"], "control.claim");
    assert_eq!(requests[2].1["type"], "question.answer");
    assert_eq!(requests[0].1, requests[2].1);
    inbox.read_with(cx, |inbox, _| {
        let response = &inbox.answers[&key()];
        assert!(!response.confirm);
        assert!(!response.draft.sending);
        assert!(!response.accepted);
        assert!(response.notice.as_ref().unwrap().contains("Could not send"));
        assert_eq!(response.draft.picks, vec![vec![1], vec![0, 2]]);
    });
}

#[ev_gui::test]
fn stale_send_completion_cannot_accept_a_replacement_projection(cx: &mut TestAppContext) {
    let (client, worker) = server(vec![(200, "{}")]);
    let inbox = inbox(cx, client);
    inbox.update(cx, |inbox, cx| {
        complete(inbox, cx);
        inbox.answer_step(&key(), "q", 1, cx);
        // replace the projection before yielding to the detached completion.
        inbox.feeds[0].items.list[0]
            .question
            .as_mut()
            .unwrap()
            .questions[0]
            .question = "Replacement prompt?".into();
        inbox.sync_answers();
        inbox.pick_answer(&key(), "q", 0, 0, cx);
    });
    cx.run_until_parked();
    assert_eq!(worker.join().unwrap().len(), 1);
    inbox.read_with(cx, |inbox, _| {
        let response = &inbox.answers[&key()];
        assert!(!response.accepted);
        assert!(!response.draft.sending);
        assert!(response.notice.is_none());
        assert_eq!(response.draft.picks, vec![vec![0], vec![]]);
    });
}

#[ev_gui::test]
fn editing_invalidates_takeover_confirmation(cx: &mut TestAppContext) {
    let client = Client::new(Endpoint::Tcp("127.0.0.1:1".into()), "viewer");
    let inbox = inbox(cx, client);
    inbox.update(cx, |inbox, cx| {
        complete(inbox, cx);
        let response = inbox.answers.get_mut(&key()).unwrap();
        response.confirm = true;
        response.notice = Some("take control".into());
        inbox.pick_answer(&key(), "q", 1, 1, cx);
        assert!(!inbox.answers[&key()].confirm);
        assert!(inbox.answers[&key()].notice.is_none());
        let response = inbox.answers.get_mut(&key()).unwrap();
        response.confirm = true;
        response.notice = Some("take control".into());
        inbox.answer_step(&key(), "q", -1, cx);
        assert!(!inbox.answers[&key()].confirm);
        assert!(inbox.answers[&key()].notice.is_none());
    });
}
