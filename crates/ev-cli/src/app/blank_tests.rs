use super::*;
use std::{
    os::unix::net::{UnixListener, UnixStream},
    thread,
    time::{Duration, Instant},
};

#[test]
#[allow(clippy::too_many_lines)] // keep the accepted-response-loss fixture and assertions together
fn blank_creation_lost_response_reuses_synced_intent_and_one_backend_root() {
    for entry in ["interactive", "ask"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("config")).unwrap();
        let mut config =
            ev_server::Config::new(root.join("server"), root.join("config"), root.into());
        config.tailscale = Some(false);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(ev_server::run_until(config, async {
                    let _ = stopped.await;
                }))
                .unwrap();
        });
        let backend = Client::new(Endpoint::Socket(root.join("server/ev.sock")), "inspect");
        let deadline = Instant::now() + Duration::from_secs(10);
        while backend.info().is_err() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        let proxy_path = root.join("proxy.sock");
        let listener = UnixListener::bind(&proxy_path).unwrap();
        let upstream = root.join("server/ev.sock");
        let state = root.join("cli");
        let records = state.join("blank-requests");
        let proxy = thread::spawn(move || {
            let mut creates = Vec::new();
            while creates.len() < 2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    bytes.push(byte[0]);
                }
                let head = String::from_utf8(bytes.clone()).unwrap();
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|n| n.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                let start = bytes.len();
                bytes.resize(start + length, 0);
                socket.read_exact(&mut bytes[start..]).unwrap();
                let create = head.starts_with("POST /v1/sessions ");
                if create {
                    let request: Create = serde_json::from_slice(&bytes[start..]).unwrap();
                    let saved: SavedBlank = serde_json::from_reader(
                        File::open(records.join(format!("{}.json", request.id)))
                            .expect("full intent must exist before request"),
                    )
                    .unwrap();
                    assert_eq!(saved.request, request);
                    creates.push(request);
                }
                let mut upstream = UnixStream::connect(&upstream).unwrap();
                upstream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                upstream.write_all(&bytes).unwrap();
                let mut response = Vec::new();
                upstream.read_to_end(&mut response).unwrap();
                if !(create && creates.len() == 1) {
                    socket.write_all(&response).unwrap();
                }
            }
            assert_eq!(creates[0], creates[1]);
        });
        let app = App {
            paths: Paths {
                state,
                config: root.join("config"),
                codex: root.join("codex"),
            },
            id: format!("{entry}-client"),
        };
        let client = Client::new(Endpoint::Socket(proxy_path), &app.id);
        let args = Args::parse(
            &["--blank".into(), "--permissions".into(), "ask".into()],
            &[],
            &["blank"],
        )
        .unwrap();
        assert!(
            app.create(&client, &args).is_err(),
            "fixture drops only the accepted response"
        );
        let sessions = backend.list().unwrap();
        assert_eq!(sessions.len(), 1);
        let id = &sessions[0].id;
        let saved_path = app.paths.state.join(format!("blank-requests/{id}.json"));
        let before = fs::read(&saved_path).unwrap();
        let retry = Args::parse(&["--blank-retry".into(), id.clone()], &[], &["blank"]).unwrap();
        assert!(
            app.create(&backend, &retry).is_err(),
            "a saved request cannot change endpoint"
        );
        let resumed = app.create(&client, &retry).unwrap();
        assert_eq!(resumed.id, *id);
        assert_eq!(resumed.cwd, sessions[0].cwd);
        assert_eq!(fs::read(saved_path).unwrap(), before);
        assert_eq!(backend.list().unwrap().len(), 1);
        proxy.join().unwrap();
        stop.send(()).unwrap();
        server.join().unwrap();
    }
}
