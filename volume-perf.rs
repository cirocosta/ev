
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "manual scratch-only supported volume export measurement"]
async fn dot_supported_volume_export_cost() {
    use http_body_util::BodyExt as _;
    use std::time::Instant;

    fn setting(name: &str, default: usize) -> usize {
        std::env::var(name).ok().map(|x| x.parse().unwrap()).unwrap_or(default)
    }

    let histories = setting("DOT_VOLUME_HISTORIES", 0);
    let files = setting("DOT_VOLUME_FILES", 1);
    let file_bytes = setting("DOT_VOLUME_FILE_BYTES", 1024);
    let count = setting("DOT_VOLUME_ROUNDS", 40);
    let mode = std::env::var("DOT_VOLUME_MODE").unwrap_or_else(|_| "http".into());
    let (root, app) = fixture(true);
    let id = "0123456789abcdef0123456789abcdef";
    let body = json!({"id":id,"inputs":[],"settings":{"provider":"codex","model":"m","permissions":"ask"}}).to_string();
    let response = request(app.clone(), "POST", "/v1/volume-sessions", &body).await;
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let result: Value = serde_json::from_slice(bytes.split(|b| *b == b'\n').rev().nth(1).unwrap()).unwrap();
    assert_eq!(result["type"], "result", "{result}");
    let session = &result["result"];
    assert_eq!(session["provisioning"]["ready"], true);
    let handle = session["volume"]["handle"].as_str().unwrap().to_owned();
    let cwd = std::path::PathBuf::from(session["cwd"].as_str().unwrap());
    let payload = vec![b'x'; file_bytes];
    for i in 0..files {
        std::fs::write(cwd.join(format!("f{i:04}")), &payload).unwrap();
    }
    assert_eq!(claim(&app, id).await.status(), StatusCode::OK);
    assert_eq!(request(app.clone(), "PUT", &format!("/v1/sessions/{id}/archive"), "{}").await.status(), StatusCode::OK);

    let other = root.path().join("disjoint");
    std::fs::create_dir(&other).unwrap();
    for i in 0..histories {
        let sid = format!("{:032x}", 0x1000 + i);
        app.sessions.create(
            &sid,
            other.to_str().unwrap(),
            Vec::new(),
            Settings { provider: "codex".into(), model: "m".into(), permissions: "ask".into(), ..Settings::default() },
            None,
        ).unwrap();
        if i % 2 == 0 {
            app.sessions.archive(&sid, "test", false).unwrap();
        }
    }
    // As a restart does: reopen the same scratch-only state. Ordinary rows
    // are now dormant, then a normal listing warms the validated catalog.
    let app = reopen(app);
    let listed: Value = value(request(app.clone(), "GET", "/v1/sessions", "").await).await;
    assert_eq!(listed.as_array().unwrap().len(), histories + 1);
    let stream = format!("/v1/volumes/{handle}/archive");
    let first = request(app.clone(), "GET", &stream, "").await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.headers()["Content-Type"], "application/x-tar");
    let archive = to_bytes(first.into_body(), (files * file_bytes + files * 4096 + (1<<20)).max(2<<20)).await.unwrap();
    let archive_bytes = archive.len();
    let copy = ev_store::volume::Volumes::open(root.path().join("proof-copy")).unwrap();
    let spec = ev_store::volume::Spec { handle: "e".repeat(32), labels: Default::default() };
    let imported = copy.import(&spec, archive.as_ref()).unwrap();
    for i in 0..files {
        assert_eq!(std::fs::read(imported.path.join(format!("f{i:04}"))).unwrap(), payload);
    }

    let mut heads = Vec::with_capacity(count);
    let mut ends = Vec::with_capacity(count);
    for _ in 0..count {
        let start = Instant::now();
        if mode == "preflight" {
            app.sessions.exportable(&handle).unwrap();
            ends.push(start.elapsed().as_nanos());
        } else {
            let response = request(app.clone(), "GET", &stream, "").await;
            heads.push(start.elapsed().as_nanos());
            assert_eq!(response.status(), StatusCode::OK);
            let mut body = response.into_body();
            let mut n = 0;
            while let Some(frame) = body.frame().await {
                if let Ok(data) = frame.unwrap().into_data() {
                    n += std::hint::black_box(data).len();
                }
            }
            ends.push(start.elapsed().as_nanos());
            assert_eq!(n, archive_bytes);
        }
    }
    ends.sort_unstable();
    heads.sort_unstable();
    let quant = |xs: &[u128], p: usize| xs.get((xs.len().saturating_sub(1))*p/100).copied().unwrap_or(0);
    println!("mode={mode} histories={histories} files={files} per_file_bytes={file_bytes} tar_bytes={archive_bytes} n={count} headers_p50_ns={} headers_p95_ns={} total_p50_ns={} total_p95_ns={}", quant(&heads,50),quant(&heads,95),quant(&ends,50),quant(&ends,95));
    app.sessions.shutdown().unwrap();
}
