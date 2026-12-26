use super::*;

fn route(parent: &str, incarnation: &str, lineage: &str, children: &str) -> String {
    format!(
        "/v1/sessions/{parent}/incarnations/{incarnation}/linked-status?lineage={lineage}&children={children}"
    )
}

#[tokio::test]
async fn linked_status_contract_and_bounds() {
    let (_root, app) = fixture(true);
    let parent = "a".repeat(32);
    let incarnation = "b".repeat(32);
    let lineage = "c".repeat(32);
    let children = (0..20)
        .rev()
        .map(|i| format!("{i:032x}"))
        .collect::<Vec<_>>();
    let joined = children.join(",");
    let path = route(&parent, &incarnation, &lineage, &joined);
    let response = request(app.clone(), "GET", &path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(!response.headers().contains_key("etag"));
    assert_eq!(
        value(response).await,
        json!({
            "parent":parent, "incarnation":incarnation, "lineage":lineage,
            "children":children.iter().map(|session| json!({"session":session,"status":"unknown"})).collect::<Vec<_>>()
        })
    );
    for invalid in [
        route("bad", &incarnation, &lineage, &joined),
        route(&parent, "bad", &lineage, &joined),
        route(&parent, &incarnation, "", &joined),
        route(&parent, &incarnation, &lineage, ""),
        route(&parent, &incarnation, &lineage, "bad"),
        route(
            &parent,
            &incarnation,
            &lineage,
            &format!("{},{}", children[0], children[0]),
        ),
        route(
            &parent,
            &incarnation,
            &lineage,
            &format!("{joined},{}", "d".repeat(32)),
        ),
        format!("{path}&extra=1"),
        format!("{path}&lineage={lineage}"),
        format!("{path}&%6cineage={lineage}"),
        format!("{path}&%63hildren={joined}"),
        format!("{path}&extra={}", "x".repeat(3000)),
        path.split("&children=").next().unwrap().to_owned(),
    ] {
        assert_eq!(
            request(app.clone(), "GET", &invalid, "").await.status(),
            StatusCode::BAD_REQUEST,
            "{invalid}"
        );
    }
    assert_eq!(app.sessions.loaded_infos(), [] as [Value; 0]);
}

#[tokio::test]
async fn linked_status_uses_client_auth() {
    let (_root, app) = fixture(false);
    let path = route(
        &"a".repeat(32),
        &"b".repeat(32),
        &"c".repeat(32),
        &"d".repeat(32),
    );
    assert_eq!(
        request(app.clone(), "GET", &path, "").await.status(),
        StatusCode::UNAUTHORIZED
    );
    let response = remote_request(app.clone(), "GET", &path).await;
    assert_eq!(response.status(), StatusCode::OK);
    let unauthenticated_client = Request::get(&path)
        .header("Authorization", "Bearer secret")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        crate::router(app)
            .oneshot(unauthenticated_client)
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
}
