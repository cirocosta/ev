use super::*;

const PULLS: &str = "/repos/o/r/pulls";

fn route(world: &mut World, request: &Request, url: &str) -> Reply {
    if request.path != PULLS {
        return github(world, request, url);
    }
    let phase = world.extra.as_str().unwrap_or_default();
    let page = request.query["page"].as_str();
    if phase == "limit" {
        return Reply::Headers(429, "Retry-After: 60\r\n".into(), json!({}));
    }
    if phase == "denied" {
        return Reply::Json(404, json!({}));
    }
    if phase == "short" {
        return Reply::Json(200, json!([{"id": 1, "number": 1}]));
    }
    let (tag, numbers) = match (phase, page) {
        ("promoted", "1") => ("promoted", [3, 1]),
        ("promoted", _) => ("tail", [2, 4]),
        (_, "1") => ("initial", [1, 2]),
        _ => ("tail", [3, 4]),
    };
    let tag = format!("\"{tag}\"");
    if request.etag.as_deref() == Some(&tag) {
        world.listed = Some(world.listed.unwrap_or_default() + 1);
        let link = match phase {
            "link-changed" => format!(
                "Link: <{url}{PULLS}?state=open&per_page=30&page=3&sort=updated&direction=desc>; rel=\"next\"\r\n"
            ),
            "link-other-collection" => {
                format!("Link: <{url}/repos/o/other/pulls?page=3>; rel=\"next\"\r\n")
            }
            "link-removed" => format!("Link: <{url}{PULLS}?page=1>; rel=\"first\"\r\n"),
            "link-last-changed" => format!(
                "Link: <{url}{PULLS}?page=9>; rel=\"last\"\r\nLink: <{url}{PULLS}?page=02>; rel=\"next\"\r\n"
            ),
            "link-fragment" => format!("Link: <{url}{PULLS}#anchor?page=3>; rel=\"next\"\r\n"),
            "link-duplicate-page" => {
                format!("Link: <{url}{PULLS}?page=2&%70age=3>; rel=\"next\"\r\n")
            }
            "link-mixed-cursor" => {
                format!("Link: <{url}{PULLS}?page=3&cursor=abc>; rel=\"next\"\r\n")
            }
            "link-conflicting-next" => format!(
                "Link: <{url}{PULLS}?page=2>; rel=\"next\"\r\nLink: <{url}{PULLS}?page=3>; rel=\"next\"\r\n"
            ),
            "link-malformed" => format!("Link: <{url}{PULLS}?page=2; rel=\"next\"\r\n"),
            "link-invalid-target" => "Link: <https:///missing-host>; rel=\"last\"\r\n".into(),
            "link-unsupported" => format!("Link: <{url}{PULLS}?after=cursor>; rel=\"next\"\r\n"),
            _ => String::new(),
        };
        return Reply::Headers(304, link, Value::Null);
    }
    let headers = if page == "1" {
        format!(
            "ETag: {tag}\r\nLink: <{url}{PULLS}?page=2>; rel=\"next\", <{url}{PULLS}?page=4>; rel=\"last\"\r\n"
        )
    } else {
        format!("ETag: {tag}\r\n")
    };
    let reply = if (phase == "hold-tail" && page == "2") || phase == "hold-first" {
        Reply::HeldHeaders
    } else {
        Reply::Headers
    };
    reply(
        200,
        headers,
        Value::Array(
            numbers
                .map(|number| json!({"id": number, "number": number}))
                .to_vec(),
        ),
    )
}

#[test]
fn warm_read_does_not_call_upstream() {
    let fixture = Fixture::start(route);
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        let first = svc.warm_pulls(OWNER, REPO, 1, false, None).await.unwrap();
        let second = svc.warm_pulls(OWNER, REPO, 1, false, None).await.unwrap();
        assert_eq!(fixture.count("GET", PULLS), 1);
        assert_eq!(second["source"], "warm");
        assert_eq!(second["has_more"], true);
        assert_eq!(second.get("next"), Some(&Value::Null));
        assert!(second.get("paging").is_none());
        assert_eq!(second["stale"], false);
        assert_eq!(second["fetched_at"], first["fetched_at"]);
        assert!(second["fetched_at"].is_string());
        assert!(second["revision"].is_string());
        assert_eq!(second["revision"], first["revision"]);
    });
}

#[test]
fn warm_short_page_has_no_more() {
    let fixture = Fixture::start(route);
    crate::lock(&fixture.world).extra = json!("short");
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        let page = svc.warm_pulls(OWNER, REPO, 1, false, None).await.unwrap();
        assert_eq!(page["source"], "warm");
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["has_more"], false);
    });
}

#[test]
fn warm_rate_limit_keeps_stale_rows() {
    let fixture = Fixture::start(route);
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        let first = svc.warm_pulls(OWNER, REPO, 1, false, None).await.unwrap();
        crate::lock(&fixture.world).extra = json!("limit");
        let stale = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        assert_eq!(stale["stale"], true);
        assert_eq!(stale["items"], first["items"]);
        assert_eq!(stale["fetched_at"], first["fetched_at"]);
        assert_eq!(stale["next"], Value::Null);
        let again = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        assert_eq!(again, stale);
        assert_eq!(fixture.count("GET", PULLS), 2);
        configure(home.path(), &fixture.url, "replacement", &["o/r"]);
        crate::lock(&fixture.world).extra = Value::Null;
        let rotated = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        assert_eq!(rotated["source"], "live");
        assert_ne!(rotated["revision"], stale["revision"]);
    });
}

#[test]
fn warm_discards_rows_after_a_legacy_list_denial() {
    let fixture = Fixture::start(route);
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        svc.warm_pulls(OWNER, REPO, 1, false, None).await.unwrap();
        crate::lock(&fixture.world).extra = json!("denied");
        assert_eq!(
            svc.list(OWNER, REPO, Kind::Pull, "open", 1)
                .await
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        assert_eq!(
            svc.warm_pulls(OWNER, REPO, 1, false, None)
                .await
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        assert_eq!(fixture.count("GET", PULLS), 2);
    });
}

#[test]
fn warm_pass_and_refresh_share_a_single_request() {
    let fixture = Fixture::start(route);
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        crate::lock(&fixture.world).extra = json!("hold-first");
        let pass = tokio::spawn({
            let svc = Arc::clone(&svc);
            async move { svc.warm_pull_pass().await }
        });
        wait_for_reads(&fixture, 1).await;
        let refresh = svc.warm_pulls(OWNER, REPO, 1, true, None);
        tokio::pin!(refresh);
        tokio::select! {
            biased;
            _ = &mut refresh => panic!("refresh returned before the held GitHub reply"),
            () = async { fixture.open_gate(); } => {},
        }
        assert_eq!(refresh.await.unwrap()["source"], "live");
        pass.await.unwrap();
        assert_eq!(fixture.count("GET", PULLS), 1);
    });
}

#[test]
fn warm_304_preserves_omitted_and_equivalent_next() {
    let fixture = Fixture::start(route);
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        let mut first = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        for phase in ["link-last-changed", "link-omitted"] {
            crate::lock(&fixture.world).extra = json!(phase);
            let checked = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
            assert_eq!(checked["source"], "live");
            assert_eq!(checked["next"], 2);
            assert_eq!(checked["items"], first["items"]);
            assert_eq!(checked["revision"], first["revision"]);
            assert_eq!(checked["paging"], first["paging"]);
            assert_ne!(checked["fetched_at"], first["fetched_at"]);
            first = checked;
        }
        assert_eq!(crate::lock(&fixture.world).listed, Some(2));
    });
}

#[test]
fn warm_304_rejects_held_tail_when_next_changes_or_is_removed() {
    for (phase, next) in [("link-changed", json!(3)), ("link-removed", Value::Null)] {
        let fixture = Fixture::start(route);
        let home = home();
        let svc = Arc::new(service(&fixture, home.path(), "token"));
        run(async {
            let first = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
            crate::lock(&fixture.world).extra = json!("hold-tail");
            let paging = first["paging"].as_str().unwrap().to_owned();
            let held = tokio::spawn({
                let svc = Arc::clone(&svc);
                async move { svc.warm_pulls(OWNER, REPO, 2, false, Some(&paging)).await }
            });
            wait_for_reads(&fixture, 2).await;
            crate::lock(&fixture.world).extra = json!(phase);
            let checked = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
            fixture.open_gate();
            assert_eq!(crate::lock(&fixture.world).listed, Some(1));
            assert_eq!(checked["source"], "live");
            assert_eq!(checked["items"], first["items"]);
            assert_ne!(checked["revision"], first["revision"]);
            assert_eq!(checked["next"], next);
            assert_ne!(checked["paging"], first["paging"]);
            assert_eq!(held.await.unwrap().unwrap_err().code, ErrorCode::Conflict);

            crate::lock(&fixture.world).extra = Value::Null;
            let omitted = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
            assert_eq!(crate::lock(&fixture.world).listed, Some(2));
            assert_eq!(omitted["source"], "live");
            assert_eq!(omitted["next"], next);
            assert_eq!(omitted["revision"], checked["revision"]);
            assert_eq!(omitted["paging"], checked["paging"]);
            if let Some(paging) = checked["paging"].as_str() {
                let tail = svc
                    .warm_pulls(OWNER, REPO, 3, false, Some(paging))
                    .await
                    .unwrap();
                assert_eq!(tail["revision"], checked["revision"]);
                assert_eq!(tail["paging"], checked["paging"]);
            }
        });
    }
}

#[test]
fn warm_304_keeps_rows_but_hides_unusable_pagination() {
    for phase in [
        "link-malformed",
        "link-invalid-target",
        "link-unsupported",
        "link-conflicting-next",
    ] {
        assert_unusable_link(phase);
    }
}

#[test]
fn warm_304_rejects_next_for_another_collection() {
    assert_unusable_link("link-other-collection");
}

#[test]
fn warm_304_fragment_does_not_supply_a_page() {
    assert_unusable_link("link-fragment");
}

#[test]
fn warm_304_rejects_duplicate_decoded_page() {
    assert_unusable_link("link-duplicate-page");
}

#[test]
fn warm_304_rejects_page_with_cursor() {
    assert_unusable_link("link-mixed-cursor");
}

fn assert_unusable_link(phase: &str) {
    let fixture = Fixture::start(route);
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        let first = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        crate::lock(&fixture.world).extra = json!(phase);
        let checked = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        assert_eq!(crate::lock(&fixture.world).listed, Some(1));
        assert_eq!(checked["source"], "warm", "{phase}");
        assert_eq!(checked["stale"], true);
        assert_eq!(checked["items"], first["items"]);
        assert_eq!(checked["revision"], first["revision"]);
        assert_eq!(checked["fetched_at"], first["fetched_at"]);
        assert_eq!(checked["next"], Value::Null);
        assert_eq!(checked["paging"], Value::Null);
        assert!(
            svc.warm_pulls(OWNER, REPO, 2, false, first["paging"].as_str())
                .await
                .is_err()
        );
        assert_eq!(fixture.count("GET", PULLS), 2);
    });
}

#[test]
fn warm_prefix_cannot_be_spliced_onto_a_live_tail() {
    let fixture = Fixture::start(route);
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        let original = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        let unchanged = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        assert_eq!(crate::lock(&fixture.world).listed, Some(1));
        assert_eq!(unchanged["items"], original["items"]);
        assert_eq!(unchanged["revision"], original["revision"]);
        assert_eq!(unchanged["paging"], original["paging"]);
        assert_eq!(unchanged["next"], 2);
        assert_ne!(unchanged["fetched_at"], original["fetched_at"]);
        let warm = svc.warm_pulls(OWNER, REPO, 1, false, None).await.unwrap();
        crate::lock(&fixture.world).extra = json!("hold-tail");
        let held = tokio::spawn({
            let svc = svc.clone();
            async move {
                svc.warm_pulls(OWNER, REPO, 2, false, original["paging"].as_str())
                    .await
            }
        });
        wait_for_reads(&fixture, 3).await;
        crate::lock(&fixture.world).extra = json!("promoted");
        assert_eq!(
            warm["next"],
            Value::Null,
            "warm [1, 2] + live [2, 4] would omit 3"
        );
        let first = svc.warm_pulls(OWNER, REPO, 1, true, None).await.unwrap();
        assert_ne!(warm["revision"], first["revision"]);
        fixture.open_gate();
        assert_eq!(held.await.unwrap().unwrap_err().code, ErrorCode::Conflict);
        let tail = svc
            .warm_pulls(OWNER, REPO, 2, false, first["paging"].as_str())
            .await
            .unwrap();
        let numbers: Vec<_> = [&first, &tail]
            .into_iter()
            .flat_map(|page| page["items"].as_array().unwrap())
            .map(|row| row["number"].as_u64().unwrap())
            .collect();
        assert_eq!(numbers, [3, 1, 2, 4]);
    });
}

async fn wait_for_reads(fixture: &Fixture, count: usize) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while fixture.count("GET", PULLS) < count {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn warm_does_not_publish_an_inflight_read_after_token_rotation() {
    let fixture = Fixture::start(route);
    let home = home();
    let svc = Arc::new(service(&fixture, home.path(), "token"));
    run(async {
        crate::lock(&fixture.world).extra = json!("hold-first");
        let held = tokio::spawn({
            let svc = svc.clone();
            async move { svc.warm_pulls(OWNER, REPO, 1, true, None).await }
        });
        wait_for_reads(&fixture, 1).await;
        configure(home.path(), &fixture.url, "replacement", &["o/r"]);
        crate::lock(&fixture.world).extra = json!("denied");
        let denied = svc
            .warm_pulls(OWNER, REPO, 1, false, None)
            .await
            .unwrap_err();
        assert_eq!(denied.code, ErrorCode::NotFound);
        fixture.open_gate();
        assert_eq!(held.await.unwrap().unwrap_err().code, ErrorCode::Conflict);
        assert_eq!(
            svc.warm_pulls(OWNER, REPO, 1, false, None)
                .await
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
    });
}
