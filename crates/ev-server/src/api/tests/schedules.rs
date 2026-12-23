use super::*;

const INSTRUCTION: &str = "Report on the detached schedule fixture";
const REPORT: &str = "The detached schedule ran";

#[derive(Clone)]
struct ReportModel;

impl ev_session::RuntimeFactory for ReportModel {
    fn provider(&self, _: &Settings) -> Result<Box<dyn ev_provider::Provider>, ev_provider::Error> {
        Ok(Box::new(self.clone()))
    }
}

impl ev_provider::Provider for ReportModel {
    fn model(&self) -> &'static str {
        "schedule-fixture"
    }

    fn complete(
        &self,
        request: &ev_provider::Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(ev_provider::Progress),
    ) -> Result<ev_provider::Response, ev_provider::Error> {
        assert!(
            request
                .messages
                .iter()
                .any(|m| m.text.contains(INSTRUCTION))
        );
        Ok(ev_provider::Response {
            message: ev_protocol::model::Message {
                role: "assistant".into(),
                text: REPORT.into(),
                ..Default::default()
            },
            usage: ev_protocol::model::Usage::default(),
            stats: ev_provider::Stats::default(),
        })
    }
}

#[tokio::test]
async fn schedule_delivers_a_report_without_a_connected_client() {
    let (root, mut app) = fixture(true);
    let mut config = ev_session::Config::new(app.config.state_dir.join("sessions"));
    config.user_home = root.path().into();
    config.config_directory = root.path().into();
    config.runtime = Some(Arc::new(ReportModel));
    app.shared_mut().sessions = Arc::new(ev_session::Manager::open(config).unwrap());

    let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    let id = "a".repeat(32);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = json!({"id":id,"session":assistant["id"],"incarnation":assistant["incarnation"],
        "first_due":now+2,"interval":60,"revision":1,"instruction":INSTRUCTION,
        "expires":now+30});
    let response = request(app.clone(), "POST", "/v1/schedules", &body.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(value(response).await["id"], id);

    // no request or event stream stays open while the worker delivers the turn
    let chapter = app.sessions.current_assistant_chapter().unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if chapter.info()["ended"]["status"] == "done" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("owner worker should run without a client");

    let reconnect = async |path: &str| {
        crate::router(app.clone())
            .oneshot(
                Request::get(path)
                    .header("X-Ev-Client", "reconnected-desk")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    };
    let response = reconnect(&format!("/v1/schedules/{id}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let status = value(response).await;
    let history = status["history"].as_array().unwrap();
    assert_eq!(history.len(), 1, "{status}");
    let run = &history[0];
    assert_eq!(run["run"]["session"], assistant["id"]);
    assert_eq!(run["observation"]["delivery"], "delivered");
    assert_eq!(run["observation"]["outcome"]["status"], "done");
    let chapter_id = assistant["id"].as_str().unwrap();
    let incarnation = assistant["incarnation"].as_str().unwrap();
    let response = reconnect(&format!(
        "/v1/sessions/{chapter_id}/incarnations/{incarnation}/records?after=0"
    ))
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let records = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let records = std::str::from_utf8(&records).unwrap();
    let events: Vec<Value> = records
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().any(|e| e["type"] == "input"
        && e["input"]["id"] == run["run"]["input_id"]
        && e["input"]["from"] == ev_protocol::INPUT_FROM_SCHEDULE));
    assert!(events.iter().any(|e| e["type"] == "message"
        && e["message"]["role"] == "assistant"
        && e["message"]["text"] == REPORT));
    app.schedule_runners.shutdown();
    app.sessions.shutdown().unwrap();
}
