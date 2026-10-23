use std::collections::BTreeSet;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use axum::{http::Method, response::Response};
use ev_protocol::{Answer, Decision, Input, Reply};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App,
    api::{ServerError, decode, json_response},
};

pub(crate) struct Queue {
    dirty: Mutex<BTreeSet<String>>,
    sender: mpsc::SyncSender<()>,
    receiver: Mutex<Option<mpsc::Receiver<()>>>,
}
impl Queue {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::sync_channel(1);
        Self {
            dirty: Mutex::new(BTreeSet::new()),
            sender,
            receiver: Mutex::new(Some(receiver)),
        }
    }
    pub fn changed(&self, id: &str) {
        if let Ok(mut dirty) = self.dirty.lock() {
            dirty.insert(id.into());
        }
        let _ = self.sender.try_send(());
    }
    fn take(&self) -> Vec<String> {
        self.dirty
            .lock()
            .map(|mut dirty| std::mem::take(&mut *dirty).into_iter().collect())
            .unwrap_or_default()
    }
}
pub(crate) fn start(app: App) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        let Some(receiver) = app
            .notice_queue
            .receiver
            .lock()
            .ok()
            .and_then(|mut receiver| receiver.take())
        else {
            return;
        };
        if let Ok(sessions) = app.sessions.list() {
            for info in sessions {
                let _ = refresh(&app, &info);
            }
        }
        loop {
            for id in app.notice_queue.take() {
                match app.sessions.describe(&id) {
                    Ok(info) => {
                        if let Err(error) = refresh(&app, &info) {
                            eprintln!("ev: notifications: {error}");
                        }
                    }
                    Err(error) if error.code == "not_found" => {
                        let _ = app.notifications.set(&format!("session/{id}"), None);
                    }
                    Err(error) => eprintln!("ev: notifications: {error}"),
                }
            }
            let _ = proposals(&app);
            if *app.shutdown.borrow() {
                return;
            }
            match receiver.recv_timeout(Duration::from_secs(1)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    })
}
fn refresh(app: &App, info: &Value) -> Result<(), ServerError> {
    let id = info.get("id").and_then(Value::as_str).unwrap_or_default();
    let verdicts = app.background.verdicts(id)?;
    app.notifications.refresh_session(info, verdicts.last())?;
    Ok(())
}
fn proposals(app: &App) -> Result<(), ServerError> {
    let proposals = app.memory.proposals()?;
    let newest = proposals.last();
    app.notifications.proposals(
        proposals.len(),
        newest.map_or("", |p| p.id.as_str()),
        newest.map_or("", |p| p.text.as_str()),
        ev_store::notify::Target::default(),
    )?;
    Ok(())
}
pub(crate) async fn events(app: App) -> Result<Response, ServerError> {
    let center = app.notifications.clone();
    let mut subscription = tokio::task::spawn_blocking(move || center.subscribe())
        .await
        .map_err(|e| ServerError::internal(e.to_string()))??;
    let initial = std::mem::take(&mut subscription.snapshot);
    let snapshot =
        json!({"type":"snapshot","version":initial.version,"notifications":initial.notifications});
    Ok(crate::stream::values(
        app,
        vec![snapshot],
        crate::stream::Source::Notifications(subscription),
        json!({"type":"ping"}),
    ))
}
pub(crate) fn dispatch(
    app: &App,
    method: &Method,
    path: &[&str],
    client: &str,
    body: &[u8],
) -> Result<Response, ServerError> {
    match (method.as_str(), path) {
        ("GET", ["v1", "notifications"]) => Ok(json_response(json!(app.notifications.list()?))),
        ("POST", ["v1", "notifications", "read"]) => {
            let request: Read = decode(body, &["ids", "all"])?;
            app.notifications.mark_read(&request.ids, request.all)?;
            Ok(json_response(json!({})))
        }
        ("POST", ["v1", "notifications", "dismiss"]) => {
            let request: Dismiss = decode(body, &["id"])?;
            app.notifications.dismiss(&request.id)?;
            Ok(json_response(json!({})))
        }
        ("POST", ["v1", "notifications", "act"]) => {
            let request: Act = decode(body, &["id", "action", "claim"])?;
            let notification = app
                .notifications
                .get(&request.id)?
                .ok_or_else(|| ServerError::not_found("no such notification"))?;
            let action = notification
                .actions
                .iter()
                .find(|a| a.id == request.action)
                .ok_or_else(|| ServerError::invalid("the notification offers no such action"))?;
            match action.effect.as_str() {
                "dismiss" => {
                    app.notifications.dismiss(&request.id)?;
                    return Ok(json_response(json!({})));
                }
                "open" => {
                    app.notifications.mark_read(&[request.id], false)?;
                    return Ok(json_response(json!({})));
                }
                _ => {}
            }
            let session = app.sessions.get(&notification.target.session)?;
            if request.claim {
                session.claim(client)?;
            }
            match action.effect.as_str() {
                "approve" | "deny" => session.decide(
                    client,
                    Decision {
                        approval: action.approval.clone(),
                        approved: action.effect == "approve",
                        ..Decision::default()
                    },
                )?,
                "answer" => session.answer(
                    client,
                    Answer {
                        question: action.question.clone(),
                        answers: vec![Reply {
                            options: vec![action.option],
                            ..Reply::default()
                        }],
                        ..Answer::default()
                    },
                )?,
                "steer" | "retry" => session.submit(
                    client,
                    Input {
                        id: ev_session::new_id(),
                        text: action.text.clone(),
                        mode: "queue".into(),
                        ..Input::default()
                    },
                )?,
                "resume_goal" => session.goal(client, json!({"action":"resume"}))?,
                "clear_goal" => session.goal(client, json!({"action":"clear"}))?,
                _ => {
                    return Err(ServerError::invalid(
                        "the action has an effect this server does not run",
                    ));
                }
            }
            app.notifications.resolve(&request.id, &action.done())?;
            Ok(json_response(json!({})))
        }
        _ => Err(ServerError::not_found("unknown notification route")),
    }
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Read {
    ids: Vec<String>,
    all: bool,
}
#[derive(Deserialize)]
struct Dismiss {
    id: String,
}
#[derive(Deserialize)]
struct Act {
    id: String,
    action: String,
    #[serde(default)]
    claim: bool,
}
