//! Actual loopback upload/export with the production volume handlers.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::Path,
    time::Instant,
};

async fn serve_volumes(root: &Path, capacity: usize) -> (App, String, tokio::task::JoinHandle<()>) {
    let config = crate::Config::new(root.join("state"), root.join("home"), root.into());
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let app = crate::make_app(
        config,
        "test".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    let uploading = app.clone();
    let exporting = app.clone();
    let router = axum::Router::new()
        .route(
            "/v1/volumes/{handle}",
            axum::routing::put(
                move |axum::extract::Path(handle): axum::extract::Path<String>, body: Body| {
                    let app = uploading.clone();
                    async move { upload_tar(app, handle, body, capacity).await }
                },
            ),
        )
        .route(
            "/v1/volumes/{handle}/archive",
            axum::routing::get(
                move |axum::extract::Path(handle): axum::extract::Path<String>| {
                    let app = exporting.clone();
                    async move { export_tar(app, handle).await }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (app, url, server)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "bounded loopback volume throughput experiment"]
async fn volume_transfer_benchmark() {
    let root = tempfile::tempdir().unwrap();
    for (case, count, size) in [("small", 512, 8192), ("large", 4, 8 << 20)] {
        let source = root.path().join(case);
        std::fs::create_dir(&source).unwrap();
        let payload = vec![0x5a; size];
        for n in 0..count {
            std::fs::write(source.join(n.to_string()), &payload).unwrap();
        }
        let archive_path = root.path().join(format!("{case}.tar"));
        ev_store::volume::export_dir(
            &source,
            &BTreeSet::new(),
            File::create(&archive_path).unwrap(),
        )
        .unwrap();
        for repetition in 0..3 {
            let mut capacities = [0, 64 << 10, CHUNK, 1 << 20];
            capacities.rotate_left(repetition);
            for capacity in capacities {
                let directory = tempfile::tempdir_in(root.path()).unwrap();
                let (app, url, server) = serve_volumes(directory.path(), capacity).await;
                for transfers in [1, 4] {
                    let client = ev_client::Client::from_url(&url, "volume-bench").unwrap();
                    let destination = ev_store::volume::Volumes::open(
                        directory.path().join(format!("received-{transfers}")),
                    )
                    .unwrap();
                    let archive_path = archive_path.clone();
                    let start = Instant::now();
                    let result = tokio::task::spawn_blocking(move || {
                        std::thread::scope(|scope| {
                            let mut handles = Vec::new();
                            for _ in 0..transfers {
                                let client = client.clone();
                                let destination = destination.clone();
                                let archive_path = &archive_path;
                                handles.push(scope.spawn(move || {
                                    let archive = File::open(archive_path).unwrap();
                                    let length = archive.metadata().unwrap().len();
                                    let handle = ev_store::volume::Volumes::new_handle().unwrap();
                                    let upload = Instant::now();
                                    let volume = client
                                        .upload_volume(&handle, &archive, length, &mut |_| {})
                                        .unwrap();
                                    let upload_us = upload.elapsed().as_micros();
                                    let pull = Instant::now();
                                    let reader = client.export_volume(&handle).unwrap();
                                    let copied = destination
                                        .import(
                                            &ev_store::volume::Spec {
                                                handle,
                                                labels: BTreeMap::new(),
                                            },
                                            reader,
                                        )
                                        .unwrap();
                                    let pull_us = pull.elapsed().as_micros();
                                    for n in 0..count {
                                        let data =
                                            std::fs::read(copied.path.join(n.to_string())).unwrap();
                                        assert_eq!(data.len(), size);
                                        assert!(data.iter().all(|byte| *byte == 0x5a));
                                    }
                                    (upload_us, pull_us, length, volume.copy_mode)
                                }));
                            }
                            handles
                                .into_iter()
                                .map(|handle| handle.join().unwrap())
                                .collect::<Vec<_>>()
                        })
                    })
                    .await
                    .unwrap();
                    let elapsed = start.elapsed();
                    eprintln!(
                        "volume-transfer case={case} repetition={repetition} buffer={capacity} transfers={transfers} total_us={} samples={result:?}",
                        elapsed.as_micros()
                    );
                }
                server.abort();
                let _ = server.await;
                app.sessions.shutdown().unwrap();
            }
        }
        std::fs::remove_file(archive_path).unwrap();
        std::fs::remove_dir_all(source).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_volume_http_roundtrip_and_truncation_preserve_retry() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::create_dir_all(source.join("empty")).unwrap();
    std::fs::write(source.join("data"), "raw non-Git data\n").unwrap();
    std::fs::set_permissions(source.join("data"), std::fs::Permissions::from_mode(0o755)).unwrap();
    symlink("data", source.join("link")).unwrap();
    let mut bytes = Vec::new();
    ev_store::volume::export_dir(&source, &BTreeSet::new(), &mut bytes).unwrap();
    let good = root.path().join("good.tar");
    let bad = root.path().join("bad.tar");
    std::fs::write(&good, &bytes).unwrap();
    std::fs::write(&bad, &bytes[..bytes.len() - 10]).unwrap();
    let (app, url, server) = serve_volumes(root.path(), 0).await;
    let client = ev_client::Client::from_url(&url, "test").unwrap();
    let destination = root.path().join("received");
    let manager = app.sessions.clone();
    let result = tokio::task::spawn_blocking(move || {
        let handle = ev_store::volume::Volumes::new_handle().unwrap();
        let bad = File::open(bad).unwrap();
        assert!(
            client
                .upload_volume(&handle, &bad, bad.metadata().unwrap().len(), &mut |_| {})
                .is_err()
        );
        assert!(
            manager
                .volume_store()
                .unwrap()
                .get(&handle)
                .unwrap()
                .is_none()
        );
        let good = File::open(good).unwrap();
        client
            .upload_volume(&handle, &good, good.metadata().unwrap().len(), &mut |_| {})
            .unwrap();
        let receiver = ev_store::volume::Volumes::open(destination).unwrap();
        let volume = receiver
            .import(
                &ev_store::volume::Spec {
                    handle,
                    labels: BTreeMap::new(),
                },
                client
                    .export_volume(&manager.list_volumes().unwrap()[0].handle)
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(volume.path.join("data")).unwrap(),
            "raw non-Git data\n"
        );
        assert_eq!(
            std::fs::metadata(volume.path.join("data"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert_eq!(
            std::fs::read_link(volume.path.join("link")).unwrap(),
            std::path::Path::new("data")
        );
        assert!(volume.path.join("empty").is_dir());
    })
    .await;
    server.abort();
    let _ = server.await;
    app.sessions.shutdown().unwrap();
    result.unwrap();
}
