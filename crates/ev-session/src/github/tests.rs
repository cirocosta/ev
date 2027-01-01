//! Fixture GitHub: a loopback HTTP server with a small world of issues,
//! comments, pull requests, checks and logs, which can apply a write and
//! then drop or hold its reply. Every test here is fixture evidence.
use super::*;
use reqwest::{Method, StatusCode, header::HeaderMap};

mod formal_review;
mod labels;
pub(crate) mod merge;
mod ready;
mod review_batch;
mod review_comment;
mod warm;
mod watch;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

const OWNER: &str = "o";
const REPO: &str = "r";
const HEAD: &str = "1111111111111111111111111111111111111111";

pub(crate) struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub authorization: Option<String>,
    pub etag: Option<String>,
    pub body: Value,
}

pub(crate) enum Reply {
    Json(u16, Value),
    Paged(Value, Option<u32>),
    Redirect(String),
    Raw(String),
    Text(u16, String),
    Headers(u16, String, Value),
    HeldHeaders(u16, String, Value),
    HeldBody(String),
    /// Close the connection without an answer.
    Drop,
    /// Wait until the gate opens, then close without an answer.
    Hold,
}

/// What a test can arrange and observe.
#[derive(Default)]
pub(crate) struct World {
    pub comments: Vec<Value>,
    pub next_id: u64,
    /// Requests by method and path, without the query.
    pub seen: Vec<(String, String, Option<String>)>,
    /// The next write is applied, and then its reply is dropped or held.
    pub after_apply: Option<&'static str>,
    /// Lists leave out comments created after this many, as a lagging index.
    pub listed: Option<usize>,
    /// Reads of one comment are held, to stop a dispatcher before its claim.
    pub hold_reads: bool,
    /// The status reads of one comment answer with instead, if any.
    pub read_status: Option<u16>,
    pub statuses_fail: bool,
    /// The download signature that is still valid.
    pub signature: u32,
    pub log_status: u16,
    pub job_status: &'static str,
    /// Whatever another module's routes keep.
    pub extra: Value,
}

pub(crate) struct Fixture {
    pub url: String,
    pub world: Arc<Mutex<World>>,
    gate: Arc<(Mutex<bool>, Condvar)>,
    stop: Arc<AtomicBool>,
    accept: Option<thread::JoinHandle<()>>,
    accepted: Arc<AtomicUsize>,
}

impl Fixture {
    pub fn start(route: fn(&mut World, &Request, &str) -> Reply) -> Self {
        Self::listen(route, false, Duration::ZERO)
    }

    fn listen(
        route: fn(&mut World, &Request, &str) -> Reply,
        keep_alive: bool,
        round_trip: Duration,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let world = Arc::new(Mutex::new(World {
            next_id: 100,
            signature: 1,
            log_status: 302,
            job_status: "completed",
            ..World::default()
        }));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let accepted = Arc::new(AtomicUsize::new(0));
        let accept = thread::spawn({
            let accepted = accepted.clone();
            let (world, gate, stop, url) = (world.clone(), gate.clone(), stop.clone(), url.clone());
            move || {
                while !stop.load(Ordering::Acquire) {
                    let Ok((stream, _)) = listener.accept() else {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    accepted.fetch_add(1, Ordering::Relaxed);
                    let (world, gate, url) = (world.clone(), gate.clone(), url.clone());
                    thread::spawn(move || {
                        if !round_trip.is_zero() {
                            // Model one extra round trip for a new connection.
                            thread::sleep(round_trip);
                        }
                        stream.set_nonblocking(false).unwrap();
                        stream.set_nodelay(true).unwrap();
                        let mut reader = BufReader::new(stream);
                        while serve(
                            &mut reader,
                            &world,
                            &gate,
                            route,
                            &url,
                            keep_alive,
                            round_trip,
                        ) {}
                    });
                }
            }
        });
        Self {
            url,
            world,
            gate,
            stop,
            accept: Some(accept),
            accepted,
        }
    }

    pub fn open_gate(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }

    pub fn count(&self, method: &str, path: &str) -> usize {
        let world = self.world.lock().unwrap();
        world
            .seen
            .iter()
            .filter(|(m, p, _)| m == method && p == path)
            .count()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.open_gate();
        self.stop.store(true, Ordering::Release);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

fn wait_for_gate(gate: &(Mutex<bool>, Condvar)) {
    let (state, ready) = gate;
    let mut open = state.lock().unwrap();
    while !*open {
        open = ready.wait(open).unwrap();
    }
}

fn serve(
    reader: &mut BufReader<TcpStream>,
    world: &Mutex<World>,
    gate: &(Mutex<bool>, Condvar),
    route: fn(&mut World, &Request, &str) -> Reply,
    url: &str,
    keep_alive: bool,
    round_trip: Duration,
) -> bool {
    let mut line = String::new();
    if !matches!(reader.read_line(&mut line), Ok(n) if n > 0) {
        return false;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let mut length = 0;
    let mut authorization = None;
    let mut etag = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap_or_default();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap_or(0),
            "authorization" => authorization = Some(value.trim().to_owned()),
            "if-none-match" => etag = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let query = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| {
            let v = percent_decode(v);
            (k.to_owned(), v)
        })
        .collect();
    let request = Request {
        method,
        path: path.to_owned(),
        query,
        authorization,
        etag,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    };
    let reply = {
        let mut world = world.lock().unwrap();
        world.seen.push((
            request.method.clone(),
            request.path.clone(),
            request.authorization.clone(),
        ));
        route(&mut world, &request, url)
    };
    if !round_trip.is_zero() {
        thread::sleep(round_trip);
    }
    let stream = reader.get_mut();
    let (status, headers, body) = match reply {
        Reply::Raw(raw) => {
            let _ = stream.write_all(raw.as_bytes());
            return false;
        }
        Reply::HeldBody(body) => {
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            wait_for_gate(gate);
            let _ = stream.write_all(body.as_bytes());
            return false;
        }
        Reply::Drop => return false,
        Reply::Hold => {
            wait_for_gate(gate);
            return false;
        }
        Reply::Json(status, value) => (status, String::new(), value.to_string()),
        Reply::Paged(value, next) => {
            let next_link = next.map_or_else(String::new, |page| {
                format!(
                    "Link: <{url}{}?page={page}>; rel=\"next\"\r\n",
                    request.path
                )
            });
            (200, next_link, value.to_string())
        }
        Reply::Redirect(location) => (302, format!("Location: {location}\r\n"), String::new()),
        Reply::Text(status, text) => (status, String::new(), text),
        Reply::HeldHeaders(status, headers, value) => {
            wait_for_gate(gate);
            (status, headers, value.to_string())
        }
        Reply::Headers(status, headers, value) => (status, headers, value.to_string()),
    };
    let connection = if keep_alive { "keep-alive" } else { "close" };
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: {connection}\r\n{headers}\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).is_ok() && keep_alive
}

#[test]
fn pooled_reads_reuse_connections_and_writes_do_not() {
    let fixture = Fixture::listen(
        |world, request, url| match request.path.as_str() {
            "/search/issues" => {
                if world.extra == true {
                    world.extra = Value::Null;
                    return Reply::Drop;
                }
                Reply::Json(
                    200,
                    json!({"total_count": 0, "incomplete_results": false, "items": []}),
                )
            }
            "/close-idle" => Reply::Raw(
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\n{}".into(),
            ),
            "/probe" => Reply::Json(200, json!({})),
            _ => github(world, request, url),
        },
        true,
        Duration::ZERO,
    );
    let home = home();
    let service = Arc::new(service(&fixture, home.path(), "t1"));
    let mcp = mcp::GithubMcp::new(service.clone(), "s".into());
    let args = json!({"repository":"o/r", "query":"test"});
    let cancel = AtomicBool::new(false);
    let read = || ev_mcp::Builtin::call(&mcp, "search_issues", &args, &cancel).unwrap();
    let accepted = || fixture.accepted.load(Ordering::Relaxed);
    read();
    read();
    assert_eq!(accepted(), 1);

    // Close the connection as the next request arrives, before answering.
    fixture.world.lock().unwrap().extra = json!(true);
    read();
    assert_eq!(accepted(), 2);
    assert_eq!(fixture.count("GET", "/search/issues"), 4);

    let settings = service.settings().unwrap();
    run(async {
        for _ in 0..2 {
            let answer = service
                .request(&settings, Method::POST, "/probe", &[], None)
                .await
                .unwrap();
            assert!(answer.status.is_success());
        }
    });
    assert_eq!(accepted(), 4);
    assert_eq!(fixture.count("POST", "/probe"), 2);

    // The server advertises keep-alive, then closes after the full response.
    run(async {
        service
            .request(&settings, Method::GET, "/close-idle", &[], None)
            .await
            .unwrap();
    });
    let before = accepted();
    read();
    assert_eq!(accepted(), before + 1);
}

#[test]
#[ignore = "loopback latency measurement with artificial round trips"]
fn measure_mcp_connection_reuse() {
    let fixture = Fixture::listen(
        |world, request, url| match request.path.as_str() {
            "/search/issues" => Reply::Json(
                200,
                json!({"total_count": 0, "incomplete_results": false, "items": []}),
            ),
            _ => github(world, request, url),
        },
        true,
        Duration::from_millis(20),
    );
    let home = home();
    let mcp = mcp::GithubMcp::new(Arc::new(service(&fixture, home.path(), "t1")), "s".into());
    let args = json!({"repository":"o/r", "query":"test"});
    let cancel = AtomicBool::new(false);
    let read = || ev_mcp::Builtin::call(&mcp, "search_issues", &args, &cancel).unwrap();
    read();
    let before = fixture.accepted.load(Ordering::Relaxed);
    let mut latencies: Vec<_> = (0..50)
        .map(|_| {
            let start = Instant::now();
            read();
            start.elapsed().as_secs_f64() * 1_000.0
        })
        .collect();
    latencies.sort_by(f64::total_cmp);
    let accepted = fixture.accepted.load(Ordering::Relaxed) - before;
    println!(
        "n=50, accepted={accepted}, min={:.2}, median={:.2}, p95={:.2}, max={:.2} ms",
        latencies[0],
        f64::midpoint(latencies[24], latencies[25]),
        latencies[47],
        latencies[49]
    );
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 3 <= bytes.len()
            && let Ok(b) = u8::from_str_radix(&value[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The world most tests share: issue 7 and its comments, pull request 3
/// whose lint check failed, then passed on a rerun of its job.
#[allow(clippy::too_many_lines)] // one table of the fixture's routes.
pub(crate) fn github(world: &mut World, request: &Request, url: &str) -> Reply {
    let repo = format!("/repos/{OWNER}/{REPO}");
    let path = request.path.strip_prefix(&repo).unwrap_or(&request.path);
    let page = request
        .query
        .get("page")
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(1);
    match (request.method.as_str(), path) {
        ("GET", path) if path.starts_with("/compare/") => {
            Reply::Json(200, json!({"merge_base_commit":{"sha":"3".repeat(40)}}))
        }
        ("GET", "/user") => Reply::Json(200, json!({"login": "owner"})),
        ("GET", "") => Reply::Json(
            200,
            json!({"permissions": {"push": true, "pull": true}, "private": false, "default_branch": "main"}),
        ),
        ("GET", "/issues") => {
            // page 1 holds only a pull request, as the issues endpoint does.
            if page == 1 {
                Reply::Paged(
                    json!([{"id": 1, "number": 3, "title": "a pull", "state": "open", "pull_request": {}, "user": {"login": "x"}}]),
                    Some(2),
                )
            } else {
                Reply::Paged(
                    json!([{"id": 2, "number": 7, "title": "an issue", "state": "open", "user": {"login": "owner"}}]),
                    None,
                )
            }
        }
        ("GET", "/issues/8") => Reply::Json(
            200,
            json!({"number":8,"body":format!("{}tail marker", "x".repeat(9000))}),
        ),
        ("GET", "/issues/3") => Reply::Json(200, json!({"number":3,"pull_request":{}})),
        ("GET", "/issues/3/comments") if page == 51 => {
            Reply::Paged(json!([{"id":1001,"body":"late comment"}]), Some(52))
        }
        ("GET", "/issues/7") => Reply::Json(
            200,
            json!({"id": 2, "number": 7, "title": "an issue", "body": "body", "state": "open", "user": {"login": "owner"}}),
        ),
        ("GET", "/issues/7/comments") => {
            let shown = world
                .listed
                .unwrap_or(world.comments.len())
                .min(world.comments.len());
            Reply::Paged(json!(world.comments[..shown]), None)
        }
        ("POST", "/issues/7/comments") => {
            world.next_id += 1;
            let comment = json!({
                "id": world.next_id,
                "body": request.body["body"],
                "user": {"login": "owner"},
                "html_url": format!("https://github.com/o/r/issues/7#issuecomment-{}", world.next_id),
            });
            world.comments.push(comment.clone());
            match world.after_apply.take() {
                Some("drop") => Reply::Drop,
                Some("hold") => Reply::Hold,
                _ => Reply::Json(201, comment),
            }
        }
        ("GET", p) if p.starts_with("/issues/comments/") => {
            if world.hold_reads {
                return Reply::Hold;
            }
            if let Some(status) = world.read_status {
                return Reply::Json(status, json!({"message": "no"}));
            }
            let id: u64 = p.rsplit('/').next().unwrap().parse().unwrap();
            match world.comments.iter().find(|c| c["id"] == id) {
                Some(comment) => Reply::Json(200, comment.clone()),
                None => Reply::Json(404, json!({"message": "Not Found"})),
            }
        }
        ("PATCH", p) if p.starts_with("/issues/comments/") => {
            let id: u64 = p.rsplit('/').next().unwrap().parse().unwrap();
            let Some(comment) = world.comments.iter_mut().find(|c| c["id"] == id) else {
                return Reply::Json(404, json!({"message": "Not Found"}));
            };
            comment["body"] = request.body["body"].clone();
            Reply::Json(200, comment.clone())
        }
        ("GET", "/pulls/3") => Reply::Json(
            200,
            json!({
                "id": 30, "number": 3, "title": "a pull", "body": "fix", "state": "open", "draft": false,
                "user": {"login": "x"},
                "head": {"ref": "topic", "sha": HEAD, "repo": {"full_name": "fork/r"}},
                "base": {"ref": "main", "sha": "2222222222222222222222222222222222222222", "repo": {"full_name": "o/r", "clone_url": "https://github.com/o/r.git"}},
            }),
        ),
        ("GET", "/issues/3/comments" | "/pulls/3/reviews" | "/pulls/3/comments") => {
            Reply::Paged(json!([]), None)
        }
        ("GET", p) if p == format!("/commits/{HEAD}/check-runs") => Reply::Paged(
            json!({"check_runs": [
                // the rerun of lint replaced its check run; build kept attempt 1.
                {"id": 502, "name": "lint", "status": "completed", "conclusion": "success", "app": {"slug": "github-actions"}, "details_url": "https://github.com/o/r/actions/runs/9/job/502"},
                {"id": 400, "name": "build", "status": "completed", "conclusion": "success", "app": {"slug": "github-actions"}, "details_url": "https://github.com/o/r/actions/runs/9/job/400"},
                {"id": 77, "name": "deploy", "status": "completed", "conclusion": "failure", "app": {"slug": "netlify"}, "details_url": "https://netlify.example/deploys/1"},
            ]}),
            None,
        ),
        ("GET", p) if p == format!("/commits/{HEAD}/status") => {
            if world.statuses_fail {
                Reply::Json(502, json!({"message": "Bad Gateway"}))
            } else {
                // a status may share a check run's name.
                Reply::Paged(
                    json!({"statuses": [{"id": 5, "context": "lint", "state": "success", "target_url": "https://ci.example/5"}]}),
                    None,
                )
            }
        }
        ("GET", "/actions/runs/9/jobs") => Reply::Json(
            200,
            json!({"jobs": [
                {"id": 501, "name": "lint", "run_attempt": 1, "status": "completed", "conclusion": "failure"},
                {"id": 400, "name": "build", "run_attempt": 1, "status": "completed", "conclusion": "success"},
                {"id": 502, "name": "lint", "run_attempt": 2, "status": "completed", "conclusion": "success"},
            ]}),
        ),
        ("GET", p) if p.starts_with("/actions/jobs/") && !p.ends_with("/logs") => {
            let id: u64 = p.rsplit('/').next().unwrap().parse().unwrap();
            let attempt = if id == 501 { 1 } else { 2 };
            let conclusion = if id == 501 { "failure" } else { "success" };
            Reply::Json(
                200,
                json!({
                    "id": id, "run_id": 9, "run_attempt": attempt, "name": "lint",
                    "status": world.job_status, "conclusion": conclusion, "head_sha": HEAD,
                    "check_run_url": format!("https://api.github.com/repos/o/r/check-runs/{id}"),
                    "steps": [{"number": 1, "name": "checkout", "status": "completed", "conclusion": "success"},
                              {"number": 2, "name": "clippy", "status": "completed", "conclusion": conclusion}],
                }),
            )
        }
        ("GET", p) if p.starts_with("/check-runs/") => Reply::Json(
            200,
            json!([
                {"path": "src/lib.rs", "start_line": 4, "end_line": 4, "annotation_level": "failure", "message": "unused variable"}
            ]),
        ),
        ("GET", p) if p.ends_with("/logs") => match world.log_status {
            302 => {
                let id = p
                    .trim_end_matches("/logs")
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .to_owned();
                Reply::Redirect(format!("{url}/download/{id}?sig={}", world.signature))
            }
            status => Reply::Json(status, json!({"message": "no"})),
        },
        ("GET", p) if p.starts_with("/download/") => {
            if request.authorization.is_some() {
                return Reply::Text(400, "credential sent to the download host".into());
            }
            let signature: u32 = request
                .query
                .get("sig")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if signature != world.signature {
                // a stale address: it has expired.
                return Reply::Text(403, "expired".into());
            }
            let id = p.rsplit('/').next().unwrap();
            Reply::Text(
                200,
                format!(
                    "job {id}\nstep checkout\n2026-11-23T10:00:00Z ##[error]src/lib.rs:4: unused variable\nend\n"
                ),
            )
        }
        _ => Reply::Json(404, json!({"message": "Not Found"})),
    }
}

pub(crate) fn service(fixture: &Fixture, home: &std::path::Path, token: &str) -> Service {
    configure(home, &fixture.url, token, &["o/r"]);
    Service::new(home.join(SETTINGS_FILE), home.join("state"))
}

/// Writes the operator's file, as an operator editing it would.
fn configure(home: &std::path::Path, api_url: &str, token: &str, repositories: &[&str]) {
    write_settings(
        home,
        &json!({"token": token, "repositories": repositories, "api_url": api_url}),
    );
}

/// Writes `settings` as the private file the service accepts, whatever the umask.
pub(crate) fn write_settings(home: &std::path::Path, settings: &Value) -> PathBuf {
    let path = home.join(SETTINGS_FILE);
    ev_store::fs::replace(&path, settings.to_string().as_bytes()).unwrap();
    path
}

pub(crate) fn run<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

fn comment_request(id: &str, body: &str) -> OperationRequest {
    OperationRequest {
        id: id.into(),
        kind: "comment.create".into(),
        number: Some(7),
        body: Some(body.into()),
        ..OperationRequest::default()
    }
}

/// A private scratch directory, removed when dropped.
pub(crate) struct Home(PathBuf);
impl Home {
    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub(crate) fn home() -> Home {
    let dir = std::env::temp_dir().join(format!("ev-github-{}", crate::new_id()));
    ev_store::fs::private_dir(&dir).unwrap();
    Home(dir)
}

#[test]
fn typed_issue_capture_excludes_preview_proof() {
    let fixture = Fixture::start(|world, request, url| match request.path.as_str() {
        "/repos/o/r/issues/7" => {
            Reply::Json(200, json!({"id": 7, "number": 7, "body": "issue body"}))
        }
        "/repos/o/r/issues/7/comments" => {
            Reply::Json(200, json!([{"id": 8, "body": "comment body"}]))
        }
        _ => github(world, request, url),
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let (_, bytes) = run(service.capture_issue("https://github.com/o/r/issues/7")).unwrap();
    let capture: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(capture["issue"]["body"], "issue body");
    assert_eq!(capture["comments"][0]["body"], "comment body");
    assert!(capture.get("preview_generation").is_none());
    assert!(capture["issue"].get("preview_revision").is_none());
    assert!(capture["comments"][0].get("preview_revision").is_none());
}

#[test]
fn repository_viewer_never_requests_optional_counts() {
    let fixture = Fixture::start(|world, request, url| match request.path.as_str() {
        "/graphql" => Reply::Hold,
        "/repos/o/r" => Reply::Json(
            200,
            json!({"default_branch":"main","permissions":{"pull":true}}),
        ),
        _ => github(world, request, url),
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let answer = run(service.repository_viewer(OWNER, REPO)).unwrap();
    assert_eq!(answer["viewer"]["default_branch"], "main");
    assert!(answer.get("open_issues").is_none());
    assert_eq!(fixture.count("POST", "/graphql"), 0);
}

#[test]
fn a_pull_reads_its_threads_beside_its_lists_and_its_pins_last() {
    let fixture = Fixture::start(|world, request, url| match request.path.as_str() {
        "/repos/o/r/pulls/3" => Reply::Json(
            200,
            json!({"number":3,"state":"open","head":{"sha":"h"},"base":{"sha":"b"}}),
        ),
        "/repos/o/r/pulls/3/comments" => Reply::HeldBody("[]".into()),
        "/repos/o/r/pulls/3/reviews" | "/repos/o/r/issues/3/comments" => {
            Reply::Json(200, json!([]))
        }
        "/graphql" => Reply::Json(
            200,
            json!({"data":{"repository":{"pullRequest":{"reviewThreads":{
                "pageInfo":{"hasNextPage":false},"nodes":[]}}}}}),
        ),
        _ => github(world, request, url),
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let asked = async {
        while fixture.count("POST", "/graphql") == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(fixture.count("GET", "/repos/o/r/pulls/3"), 1);
        fixture.open_gate();
    };
    let (answer, ()) = run(async {
        let read = async { tokio::join!(service.pull(OWNER, REPO, 3), asked) };
        tokio::time::timeout(Duration::from_secs(5), read).await
    })
    .expect("the thread query must not wait for a list");
    assert_eq!(answer.unwrap()["head_sha"], "h");
    let world = fixture.world.lock().unwrap();
    let last = world.seen.last().unwrap();
    assert_eq!(
        (last.0.as_str(), last.1.as_str()),
        ("GET", "/repos/o/r/pulls/3")
    );
}

#[test]
fn slow_open_counts_do_not_hold_the_repository_read() {
    let fixture = Fixture::start(|world, request, url| match request.path.as_str() {
        "/graphql" => Reply::Hold,
        "/repos/o/r" => Reply::Json(
            200,
            json!({"default_branch":"main","permissions":{"pull":true}}),
        ),
        _ => github(world, request, url),
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let answer = run(async {
        tokio::time::timeout(Duration::from_secs(5), service.repository(OWNER, REPO)).await
    })
    .expect("metadata must finish while the GraphQL reply is held")
    .unwrap();
    assert_eq!(fixture.count("POST", "/graphql"), 1);
    assert_eq!(answer["viewer"]["default_branch"], "main");
    assert!(answer["open_issues"].is_null());
    assert!(answer["open_pulls"].is_null());
}

#[test]
fn a_held_reply_and_a_restart_leave_exactly_one_comment() {
    let fixture = Fixture::start(github);
    let home = home();
    let id = "a1".repeat(16);
    fixture.world.lock().unwrap().after_apply = Some("hold");
    // the server stops after GitHub applied the comment, before its reply.
    run(async {
        let first = service(&fixture, home.path(), "t1");
        let request = comment_request(&id, "looks good");
        let attempt = tokio::time::timeout(
            Duration::from_millis(1500),
            first.submit(OWNER, REPO, "ios", request),
        )
        .await;
        assert!(attempt.is_err(), "the reply is held");
    });
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/comments"), 1);
    // a new process: the claim on disk says the write may have gone out.
    let status = run(async {
        let second = service(&fixture, home.path(), "t1");
        second
            .submit(OWNER, REPO, "ios", comment_request(&id, "looks good"))
            .await
            .unwrap()
    });
    assert_eq!(status["phase"], "applied", "{status}");
    assert_eq!(status["reconciled"], true);
    assert_eq!(status["receipt"]["body"], "looks good");
    assert_eq!(
        fixture.count("POST", "/repos/o/r/issues/7/comments"),
        1,
        "never sent twice"
    );
    assert_eq!(fixture.world.lock().unwrap().comments.len(), 1);
}

#[test]
fn a_lost_reply_stays_unknown_until_the_marker_is_listed() {
    let fixture = Fixture::start(github);
    let home = home();
    let id = "b2".repeat(16);
    {
        let mut world = fixture.world.lock().unwrap();
        world.after_apply = Some("drop");
        // the index lags: the new comment is not listed yet.
        world.listed = Some(0);
    }
    let service = service(&fixture, home.path(), "t1");
    let status = run(service.submit(OWNER, REPO, "ios", comment_request(&id, "hi"))).unwrap();
    assert_eq!(status["phase"], "unknown", "{status}");
    // a retry observes; it does not send.
    let again = run(service.submit(OWNER, REPO, "ios", comment_request(&id, "hi"))).unwrap();
    assert_eq!(again["phase"], "unknown");
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/comments"), 1);
    fixture.world.lock().unwrap().listed = None;
    let found = run(service.operation(&id)).unwrap();
    assert_eq!(found["phase"], "applied", "{found}");
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/comments"), 1);
}

#[test]
fn a_marker_by_another_account_is_no_evidence() {
    let fixture = Fixture::start(github);
    let home = home();
    let id = "c3".repeat(16);
    {
        let mut world = fixture.world.lock().unwrap();
        world.after_apply = Some("drop");
        world.listed = Some(0);
    }
    let service = service(&fixture, home.path(), "t1");
    let status = run(service.submit(OWNER, REPO, "ios", comment_request(&id, "x"))).unwrap();
    assert_eq!(status["phase"], "unknown");
    {
        let mut world = fixture.world.lock().unwrap();
        world.comments[0]["user"]["login"] = json!("mallory");
        world.listed = None;
    }
    assert_eq!(run(service.operation(&id)).unwrap()["phase"], "unknown");
}

#[test]
fn concurrent_retries_send_once() {
    let fixture = Fixture::start(github);
    let home = home();
    let id = "d4".repeat(16);
    let service = Arc::new(service(&fixture, home.path(), "t1"));
    let statuses = run(async {
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let service = service.clone();
                let request = comment_request(&id, "once");
                tokio::spawn(async move { service.submit(OWNER, REPO, "ios", request).await })
            })
            .collect();
        let mut out = Vec::new();
        for task in tasks {
            out.push(task.await.unwrap().unwrap());
        }
        out
    });
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/comments"), 1);
    let receipts: std::collections::HashSet<String> = statuses
        .iter()
        .map(|s| s["receipt"]["id"].to_string())
        .collect();
    assert_eq!(receipts.len(), 1, "{statuses:?}");
    assert!(statuses.iter().all(|s| s["phase"] == "applied"));
}

#[test]
fn an_id_reused_for_other_content_conflicts() {
    let fixture = Fixture::start(github);
    let home = home();
    let id = "e5".repeat(16);
    let service = service(&fixture, home.path(), "t1");
    run(service.submit(OWNER, REPO, "ios", comment_request(&id, "one"))).unwrap();
    let error = run(service.submit(OWNER, REPO, "ios", comment_request(&id, "two"))).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(fixture.count("POST", "/repos/o/r/issues/7/comments"), 1);
}

#[test]
fn a_new_credential_never_sends_a_queued_write() {
    let fixture = Fixture::start(github);
    let home = home();
    fixture
        .world
        .lock()
        .unwrap()
        .comments
        .push(json!({"id": 9, "body": "old", "user": {"login": "owner"}}));
    let id = "f6".repeat(16);
    let edit = OperationRequest {
        id: id.clone(),
        kind: "comment.update".into(),
        comment_id: Some(9),
        body: Some("new".into()),
        expect: Some(writes::Expect {
            title: None,
            body: Some("old".into()),
        }),
        ..OperationRequest::default()
    };
    // stop the server while the edit is recorded but not yet claimed.
    fixture.world.lock().unwrap().hold_reads = true;
    run(async {
        let first = service(&fixture, home.path(), "t1");
        let attempt = tokio::time::timeout(
            Duration::from_millis(800),
            first.submit(OWNER, REPO, "ios", edit.clone()),
        )
        .await;
        assert!(attempt.is_err());
    });
    fixture.world.lock().unwrap().hold_reads = false;
    let error =
        run(service(&fixture, home.path(), "t2").submit(OWNER, REPO, "ios", edit)).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden, "{error:?}");
    // the refusal is recorded: the old token back does not send it.
    let status = run(service(&fixture, home.path(), "t1").operation(&id)).unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    assert_eq!(status["error"]["code"], "forbidden");
    assert_eq!(fixture.count("PATCH", "/repos/o/r/issues/comments/9"), 0);
}

#[test]
fn an_edit_of_a_changed_comment_is_a_conflict_with_the_current_text() {
    let fixture = Fixture::start(github);
    let home = home();
    fixture
        .world
        .lock()
        .unwrap()
        .comments
        .push(json!({"id": 9, "body": "theirs", "user": {"login": "owner"}}));
    let service = service(&fixture, home.path(), "t1");
    let edit = OperationRequest {
        id: "a7".repeat(16),
        kind: "comment.update".into(),
        comment_id: Some(9),
        body: Some("mine".into()),
        expect: Some(writes::Expect {
            title: None,
            body: Some("original".into()),
        }),
        ..OperationRequest::default()
    };
    let status = run(service.submit(OWNER, REPO, "ios", edit)).unwrap();
    assert_eq!(status["phase"], "rejected");
    assert_eq!(status["error"]["code"], "conflict");
    assert_eq!(status["current"]["body"], "theirs");
    assert_eq!(fixture.count("PATCH", "/repos/o/r/issues/comments/9"), 0);
}

#[test]
fn an_unlisted_repository_is_refused_before_github_is_asked() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let error = run(service.list("other", "repo", Kind::Issue, "open", 1)).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(fixture.world.lock().unwrap().seen.len(), 0);
}

/// The GitHub CLI's login is enough: a list only narrows what it reaches.
#[test]
fn a_repository_needs_no_list_and_a_list_still_restricts() {
    let home = home();
    let service = Service::new(home.path().join(SETTINGS_FILE), home.path().join("state"));
    let named = |remote: &str| {
        service
            .worktree_repository(remote)
            .map(|repo| format!("{}/{}/{}", repo.web_url, repo.owner, repo.name))
            .map_err(|error| error.code)
    };
    // no file.
    assert_eq!(
        named("git@github.com:any/repo.git").unwrap(),
        "https://github.com/any/repo"
    );
    for refused in [
        "git@gitlab.com:any/repo.git",
        "https://github.com/any",
        "https://github.com/a/b/c",
    ] {
        assert_eq!(
            named(refused).unwrap_err(),
            ErrorCode::Forbidden,
            "{refused}"
        );
    }
    for (repositories, allowed) in [(json!(["o/r"]), false), (json!([]), false)] {
        write_settings(home.path(), &json!({"repositories": repositories}));
        assert_eq!(named("git@github.com:any/repo.git").is_ok(), allowed);
    }

    let fixture = Fixture::start(|world, request, url| {
        if request.path == "/repos/any/repo/issues" {
            return Reply::Paged(json!([]), None);
        }
        github(world, request, url)
    });
    write_settings(home.path(), &json!({"token": "t1", "api_url": fixture.url}));
    run(service.list("any", "repo", Kind::Issue, "open", 1)).expect("any repository");
    assert_eq!(
        run(service.connection()).unwrap()["repositories"],
        json!([]),
        "there is no list to show"
    );
    let warm = run(service.warm_settings("any/repo")).err().unwrap();
    assert_eq!(warm.reason, Some("github_warm_pulls_disabled"));
}

#[test]
fn nothing_is_warmed_or_asked_of_the_cli_without_a_list() {
    let home = home();
    let service = Arc::new(cli_service(home.path(), fake_gh(home.path(), "gho_cli", 0)));
    run(service.warm_pull_pass());
    assert_eq!(gh_runs(home.path()), 0);
}

#[test]
fn browser_issue_detail_keeps_viewer_and_actions() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let detail = run(service.issue(OWNER, REPO, 7)).unwrap();
    assert_eq!(fixture.count("GET", "/repos/o/r"), 1);
    assert_eq!(detail.as_object().unwrap().len(), 6);
    assert_eq!(detail["preview_generation"].as_str().unwrap().len(), 64);
    assert_eq!(detail["repository"], "o/r");
    assert_eq!(
        detail["viewer"],
        json!({"login":"owner", "permission":"write", "private":false, "default_branch":"main"})
    );
    assert_eq!(detail["item"]["number"], 7);
    assert_eq!(detail["item"]["body"], "body");
    assert_eq!(
        detail["item"]["actions"],
        json!({"comment":true, "edit":true, "close":true, "reopen":false})
    );
    assert_eq!(detail["comments"], json!([]));
    assert_eq!(detail["complete"], true);
}

#[test]
fn an_issue_list_follows_pages_of_pull_requests() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let page = run(service.list(OWNER, REPO, Kind::Issue, "open", 1)).unwrap();
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{page}");
    assert_eq!(items[0]["number"], 7);
    assert_eq!(page["next"], Value::Null);
}

#[test]
fn checks_keep_sources_attempts_and_read_no_logs() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let checks = run(service.checks(OWNER, REPO, 3)).unwrap();
    assert_eq!(checks["head_sha"], HEAD);
    assert_eq!(checks["summary"], "failed", "the external deploy failed");
    let runs = checks["check_runs"].as_array().unwrap();
    let lint = runs.iter().find(|r| r["name"] == "lint").unwrap();
    assert_eq!(lint["actions"]["attempt"], 2);
    let attempts = lint["actions"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        (
            attempts[0]["job_id"].as_u64(),
            attempts[0]["conclusion"].as_str()
        ),
        (Some(501), Some("failure"))
    );
    let build = runs.iter().find(|r| r["name"] == "build").unwrap();
    assert_eq!(
        build["actions"]["attempt"], 1,
        "a partial rerun keeps earlier jobs"
    );
    let deploy = runs.iter().find(|r| r["name"] == "deploy").unwrap();
    assert_eq!(
        (deploy["provider"].as_str(), deploy["actions"].is_null()),
        (Some("netlify"), true)
    );
    // a status named like a check run stays its own row.
    assert_eq!(checks["statuses"][0]["name"], "lint");
    assert_eq!(checks["statuses"][0]["kind"], "status");
    run(service.job(OWNER, REPO, 501)).unwrap();
    let logs = fixture
        .world
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter(|(_, p, _)| p.ends_with("/logs"))
        .count();
    assert_eq!(logs, 0, "list and detail reads fetch no log");
}

#[test]
fn an_unread_source_keeps_the_summary_from_green() {
    let fixture = Fixture::start(|world, request, url| {
        // only passing check runs here.
        if request.path.ends_with("/check-runs") {
            return Reply::Paged(
                json!({"check_runs": [{"id": 1, "name": "lint", "status": "completed", "conclusion": "success", "app": {"slug": "x"}}]}),
                None,
            );
        }
        github(world, request, url)
    });
    fixture.world.lock().unwrap().statuses_fail = true;
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let checks = run(service.checks(OWNER, REPO, 3)).unwrap();
    assert_eq!(checks["summary"], "partial", "{checks}");
    assert_eq!(checks["coverage"]["statuses"], "partial");
    assert_eq!(checks["missing"][0]["source"], "statuses");
}

#[test]
fn a_job_log_is_read_without_the_credential_and_shows_the_error() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let log = run(service.job_log(OWNER, REPO, 501, None, None)).unwrap();
    assert_eq!(log["state"], "readable", "{log}");
    assert_eq!(log["job"]["attempt"], 1);
    assert_eq!(log["job"]["failing_step"], 2);
    assert!(
        log["segment"]["text"]
            .as_str()
            .unwrap()
            .contains("##[error]src/lib.rs:4")
    );
    let world = fixture.world.lock().unwrap();
    let download = world
        .seen
        .iter()
        .find(|(_, p, _)| p.starts_with("/download/"))
        .unwrap();
    assert!(
        download.2.is_none(),
        "no credential crosses to the download host"
    );
    let api = world
        .seen
        .iter()
        .find(|(_, p, _)| p.ends_with("/logs"))
        .unwrap();
    assert_eq!(api.2.as_deref(), Some("Bearer t1"));
}

#[test]
fn an_expired_download_address_is_asked_for_again() {
    let fixture = Fixture::start(|world, request, url| {
        let reply = github(world, request, url);
        // each address expires as soon as it is handed out.
        if request.path.ends_with("/logs") && world.signature == 1 {
            world.signature = 2;
            return Reply::Redirect(format!("{url}/download/501?sig=1"));
        }
        reply
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let log = run(service.job_log(OWNER, REPO, 501, None, None)).unwrap();
    assert_eq!(log["state"], "readable", "{log}");
    assert_eq!(fixture.count("GET", "/repos/o/r/actions/jobs/501/logs"), 2);
}

#[test]
fn a_truncated_job_log_can_be_retried_without_hiding_a_size_error() {
    let fixture =
        Fixture::start(|world, request, url| {
            if request.path == "/download/501" {
                match world
                    .seen
                    .iter()
                    .filter(|(_, path, _)| path == &request.path)
                    .count()
                {
                    1 => return Reply::Raw(
                        "HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\nshort"
                            .into(),
                    ),
                    3 => return Reply::Raw(
                        "HTTP/1.1 200 OK\r\nContent-Length: 33554433\r\nConnection: close\r\n\r\n"
                            .into(),
                    ),
                    _ => {}
                }
            }
            github(world, request, url)
        });
    let home = home();
    let mut service = service(&fixture, home.path(), "t1");
    for (downloads, expected) in [(1, "error"), (2, "readable"), (3, "too_large")] {
        if expected == "too_large" {
            // a server that kept the readable copy would answer from it.
            service = self::service(&fixture, home.path(), "t1");
        }
        let log = run(service.job_log(OWNER, REPO, 501, Some(0), None)).unwrap();
        assert_eq!(log["state"], expected, "{log}");
        assert_eq!(fixture.count("GET", "/download/501"), downloads);
        if expected == "readable" {
            assert_eq!(log["segment"]["offset"], 0);
            assert!(
                log["segment"]["text"]
                    .as_str()
                    .unwrap()
                    .contains("##[error]")
            );
        } else {
            assert!(log.get("segment").is_none());
        }
    }
}

#[test]
fn earlier_actions_log_page_meets_the_window_it_came_from() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path == "/download/501" {
            let mut bytes = vec![b'x'; 99_152];
            bytes[847..851].copy_from_slice("🦀".as_bytes());
            bytes[39_999] = b'\n';
            bytes[49_999] = b'\n';
            return Reply::Text(200, String::from_utf8(bytes).unwrap());
        }
        github(world, request, url)
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let initial = run(service.job_log(OWNER, REPO, 501, None, None)).unwrap();
    let anchor = initial["segment"]["offset"].as_u64().unwrap();
    assert_eq!(anchor, 50_000);
    let earlier = run(service.job_log_before(OWNER, REPO, 501, anchor, None)).unwrap();
    assert_eq!(earlier["state"], "readable");
    assert_eq!(earlier["segment"]["end"], anchor);
    assert_eq!(earlier["segment"]["offset"], 40_000);
    let later = run(service.job_log(OWNER, REPO, 501, Some(anchor), None)).unwrap();
    assert_eq!(later["segment"], initial["segment"]);
}

#[test]
fn cold_job_log_slots_leave_warm_pages_open_and_release_on_abort_and_error() {
    let fixture = Fixture::start(|world, request, url| {
        match request.path.as_str() {
            "/download/502" | "/download/503" => {
                return Reply::HeldBody("held\n".into());
            }
            "/download/504" => {
                return Reply::Raw(
                    "HTTP/1.1 200 OK\r\nContent-Length: 30\r\nConnection: close\r\n\r\nshort"
                        .into(),
                );
            }
            _ => {}
        }
        github(world, request, url)
    });
    let home = home();
    let service = Arc::new(service(&fixture, home.path(), "t1"));
    run(async {
        // The real API and signed-download fixture must run; no synthetic cache entry.
        assert_eq!(
            service.job_log(OWNER, REPO, 501, None, None).await.unwrap()["state"],
            "readable"
        );
        let cold = |job| {
            let service = service.clone();
            tokio::spawn(async move { service.job_log(OWNER, REPO, job, None, None).await })
        };
        let fixture = &fixture;
        let wait_for_download = |job| async move {
            let path = format!("/download/{job}");
            tokio::time::timeout(Duration::from_secs(5), async {
                while fixture.count("GET", &path) == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
            .await
            .unwrap();
        };
        let one = cold(502);
        let two = cold(503);
        wait_for_download(502).await;
        wait_for_download(503).await;

        let warm = tokio::time::timeout(
            Duration::from_secs(5),
            service.job_log_before(OWNER, REPO, 501, 8, Some(8)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(warm["state"], "readable");
        assert_eq!(fixture.count("GET", "/download/501"), 1);
        assert_eq!(fixture.count("GET", "/repos/o/r/actions/jobs/501/logs"), 2);

        assert_eq!(service.log_downloads.available_permits(), 0);

        one.abort();
        assert!(one.await.unwrap_err().is_cancelled());
        assert_eq!(service.log_downloads.available_permits(), 1);
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            service.job_log(OWNER, REPO, 504, None, None),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(error["state"], "error");
        assert_eq!(fixture.count("GET", "/download/504"), 1);
        assert_eq!(service.log_downloads.available_permits(), 1);

        fixture.open_gate();
        assert_eq!(two.await.unwrap().unwrap()["state"], "readable");
        assert_eq!(
            service.log_downloads.available_permits(),
            logs::LOG_DOWNLOADS
        );
    });
}

#[test]
fn four_cold_job_logs_wait_for_download_slots_and_return_text() {
    let fixture = Fixture::start(|world, request, url| {
        if let Some(job) = request.path.strip_prefix("/download/") {
            return Reply::HeldBody(format!("job {job}\n"));
        }
        github(world, request, url)
    });
    let home = home();
    let service = Arc::new(service(&fixture, home.path(), "t1"));
    run(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let jobs = [501, 502, 503, 504].map(|job| {
                let service = service.clone();
                (
                    job,
                    tokio::spawn(
                        async move { service.job_log(OWNER, REPO, job, Some(0), None).await },
                    ),
                )
            });
            while !jobs.iter().all(|(job, _)| {
                fixture.count("GET", &format!("/repos/o/r/actions/jobs/{job}/logs")) == 1
            }) || service.log_downloads.available_permits() != 0
            {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            // Keep the slots occupied past the former 750 ms wait limit.
            tokio::time::sleep(Duration::from_secs(1)).await;
            fixture.open_gate();
            for (job, result) in jobs {
                let result = result.await.unwrap().unwrap();
                assert_eq!(result["state"], "readable", "job {job}: {result}");
                assert_eq!(result["segment"]["text"], format!("job {job}\n"));
            }
        })
        .await
        .unwrap();
    });
}

#[test]
fn paging_a_completed_job_log_downloads_it_once() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let pages = [
        run(service.job_log(OWNER, REPO, 501, None, None)).unwrap(),
        run(service.job_log(OWNER, REPO, 501, Some(0), Some(8))).unwrap(),
        run(service.job_log(OWNER, REPO, 501, Some(8), Some(8))).unwrap(),
        run(service.job_log_before(OWNER, REPO, 501, 16, Some(8))).unwrap(),
    ];
    for page in &pages {
        assert_eq!(page["state"], "readable", "{page}");
    }
    assert_eq!(pages[1]["segment"]["offset"], 0);
    assert_eq!(pages[2]["segment"]["offset"], 8);
    assert_eq!(pages[3]["segment"]["end"], 16);
    assert_eq!(fixture.count("GET", "/download/501"), 1);
    // every page still asks GitHub for the job and its log as the caller.
    assert_eq!(fixture.count("GET", "/repos/o/r/actions/jobs/501"), 4);
    assert_eq!(fixture.count("GET", "/repos/o/r/actions/jobs/501/logs"), 4);
}

#[test]
fn concurrent_cold_log_pages_share_one_download() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path == "/download/501" {
            return Reply::HeldBody("0123456789abcdef".into());
        }
        github(world, request, url)
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    run(async {
        let pages = async {
            tokio::join!(
                service.job_log(OWNER, REPO, 501, Some(0), Some(8)),
                service.job_log(OWNER, REPO, 501, Some(8), Some(8)),
            )
        };
        let release = async {
            wait_for_requests(&fixture, "/download/501", 1).await;
            wait_for_requests(&fixture, "/repos/o/r/actions/jobs/501/logs", 2).await;
            // Let the second authorized reader reach the held download.
            let _ = tokio::time::timeout(
                Duration::from_millis(250),
                wait_for_requests(&fixture, "/download/501", 2),
            )
            .await;
            fixture.open_gate();
        };
        let ((first, second), ()) = tokio::join!(pages, release);
        assert_eq!(first.unwrap()["segment"]["text"], "01234567");
        assert_eq!(second.unwrap()["segment"]["text"], "89abcdef");
    });
    assert_eq!(fixture.count("GET", "/download/501"), 1);
    assert_eq!(fixture.count("GET", "/repos/o/r/actions/jobs/501/logs"), 2);
}

async fn wait_for_requests(fixture: &Fixture, path: &str, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while fixture.count("GET", path) < count {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn concurrent_cold_log_pages_share_one_login() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path == "/user" {
            return Reply::HeldBody(r#"{"login":"fixture"}"#.into());
        }
        github(world, request, url)
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    run(async {
        let first = service.job_log(OWNER, REPO, 501, Some(0), Some(8));
        let second = service.job_log(OWNER, REPO, 501, Some(8), Some(8));
        let release = async {
            wait_for_requests(&fixture, "/user", 1).await;
            let _ = tokio::time::timeout(
                Duration::from_millis(250),
                wait_for_requests(&fixture, "/user", 2),
            )
            .await;
            fixture.open_gate();
        };
        let (first, second, ()) = tokio::join!(first, second, release);
        assert_eq!(first.unwrap()["state"], "readable");
        assert_eq!(second.unwrap()["state"], "readable");
    });
    assert_eq!(fixture.count("GET", "/user"), 1);
}

#[test]
fn a_waiting_log_reader_takes_over_after_cancellation() {
    for path in ["/user", "/download/501"] {
        let fixture = Fixture::start(|world, request, url| {
            if world.extra["held_path"] == request.path
                && world
                    .seen
                    .iter()
                    .filter(|(_, seen, _)| seen == &request.path)
                    .count()
                    == 1
            {
                return Reply::Hold;
            }
            github(world, request, url)
        });
        let home = home();
        fixture.world.lock().unwrap().extra = json!({"held_path": path});
        let service = Arc::new(service(&fixture, home.path(), "t1"));
        run(async {
            let reader = || {
                let service = service.clone();
                tokio::spawn(
                    async move { service.job_log(OWNER, REPO, 501, Some(0), Some(8)).await },
                )
            };
            let first = reader();
            wait_for_requests(&fixture, path, 1).await;
            let second = reader();
            tokio::time::timeout(Duration::from_secs(10), async {
                while !(if path == "/user" {
                    crate::lock(&service.login_gates)
                        .values()
                        .any(|gate| gate.strong_count() == 2)
                } else {
                    crate::lock(&service.log_gates)
                        .values()
                        .any(|gate| gate.strong_count() == 2)
                }) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            first.abort();
            assert!(first.await.unwrap_err().is_cancelled());
            wait_for_requests(&fixture, path, 2).await;
            let answer = tokio::time::timeout(Duration::from_secs(10), second)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(answer["state"], "readable", "{path}: {answer}");
            fixture.open_gate();
        });
        assert_eq!(fixture.count("GET", path), 2);
    }
}

#[test]
fn a_kept_job_log_stays_with_its_job_and_credential() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let read = |job| run(service.job_log(OWNER, REPO, job, Some(0), None)).unwrap();
    assert_eq!(read(501)["state"], "readable");
    let other = read(502);
    assert!(
        other["segment"]["text"]
            .as_str()
            .unwrap()
            .starts_with("job 502")
    );
    assert_eq!(fixture.count("GET", "/download/502"), 1);

    configure(home.path(), &fixture.url, "t2", &["o/r"]);
    assert_eq!(read(501)["state"], "readable");
    assert_eq!(
        fixture.count("GET", "/download/501"),
        2,
        "another credential downloads its own copy"
    );

    // the credential that read it can no longer: the kept text stays hidden.
    fixture.world.lock().unwrap().log_status = 403;
    let denied = read(501);
    assert_eq!(denied["state"], "inaccessible", "{denied}");
    assert!(denied.get("segment").is_none());
    assert_eq!(fixture.count("GET", "/download/501"), 2);
}

#[test]
fn a_failed_job_log_download_is_not_kept() {
    let fixture = Fixture::start(|world, request, url| {
        if request.path == "/download/501" && world.extra.get("failed").is_none() {
            world.extra = json!({"failed": true});
            return Reply::Text(500, "busy".into());
        }
        github(world, request, url)
    });
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let read = || run(service.job_log(OWNER, REPO, 501, Some(0), None)).unwrap();
    assert_eq!(read()["state"], "error");
    assert_eq!(read()["state"], "readable");
    assert_eq!(read()["state"], "readable");
    assert_eq!(fixture.count("GET", "/download/501"), 2);
}

#[test]
fn log_states_say_why_there_is_no_text() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    for (status, state) in [
        (403, "inaccessible"),
        (410, "unavailable"),
        (404, "unavailable"),
        (500, "error"),
    ] {
        fixture.world.lock().unwrap().log_status = status;
        let log = run(service.job_log(OWNER, REPO, 501, None, None)).unwrap();
        assert_eq!(log["state"], state, "{status}");
        assert_eq!(
            log["job"]["conclusion"], "failure",
            "the conclusion stays visible"
        );
    }
    fixture.world.lock().unwrap().job_status = "in_progress";
    let log = run(service.job_log(OWNER, REPO, 501, None, None)).unwrap();
    assert_eq!(log["state"], "not_yet");
}

#[test]
fn the_settings_file_names_the_repositories_and_never_the_token() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "secret-token");
    let connection = run(service.connection()).unwrap();
    assert_eq!(connection["login"], "owner");
    assert_eq!(connection["repositories"][0]["full_name"], "o/r");
    assert!(!connection.to_string().contains("secret-token"));
    // with no file, the CLI is asked; this one has no login.
    let mut missing = Service::new(home.path().join("none.json"), home.path().join("s"));
    missing.gh_programs = vec![fake_gh(home.path(), "", 0)];
    assert_eq!(
        run(missing.connection()).unwrap_err().code,
        ErrorCode::Unavailable
    );
}

fn edit_of_nine(id: &str) -> OperationRequest {
    OperationRequest {
        id: id.into(),
        kind: "comment.update".into(),
        comment_id: Some(9),
        body: Some("new".into()),
        expect: Some(writes::Expect {
            title: None,
            body: Some("old".into()),
        }),
        ..OperationRequest::default()
    }
}

#[test]
fn a_refused_check_rejects_the_write_so_it_is_never_sent_later() {
    let fixture = Fixture::start(github);
    let home = home();
    {
        let mut world = fixture.world.lock().unwrap();
        world
            .comments
            .push(json!({"id": 9, "body": "old", "user": {"login": "owner"}}));
        world.read_status = Some(403);
    }
    let id = "b8".repeat(16);
    let service = service(&fixture, home.path(), "t1");
    let status = run(service.submit(OWNER, REPO, "ios", edit_of_nine(&id))).unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    fixture.world.lock().unwrap().read_status = None;
    // a restart finds nothing to send.
    assert_eq!(run(service.recover()), 0);
    assert_eq!(fixture.count("PATCH", "/repos/o/r/issues/comments/9"), 0);
}

#[test]
fn a_failed_check_leaves_the_write_queued_and_says_so_as_unavailable() {
    let fixture = Fixture::start(github);
    let home = home();
    {
        let mut world = fixture.world.lock().unwrap();
        world
            .comments
            .push(json!({"id": 9, "body": "old", "user": {"login": "owner"}}));
        world.read_status = Some(502);
    }
    let id = "c9".repeat(16);
    let service = service(&fixture, home.path(), "t1");
    let error = run(service.submit(OWNER, REPO, "ios", edit_of_nine(&id))).unwrap_err();
    // not a refusal: the client keeps the write pending under its id.
    assert_eq!(error.code, ErrorCode::Unavailable);
    fixture.world.lock().unwrap().read_status = None;
    let status = run(service.submit(OWNER, REPO, "ios", edit_of_nine(&id))).unwrap();
    assert_eq!(status["phase"], "applied", "{status}");
    assert_eq!(fixture.count("PATCH", "/repos/o/r/issues/comments/9"), 1);
}

#[test]
fn a_write_queued_long_before_a_restart_is_not_sent() {
    let fixture = Fixture::start(github);
    let home = home();
    fixture
        .world
        .lock()
        .unwrap()
        .comments
        .push(json!({"id": 9, "body": "old", "user": {"login": "owner"}}));
    fixture.world.lock().unwrap().read_status = Some(502);
    let id = "d0".repeat(16);
    let service = service(&fixture, home.path(), "t1");
    assert!(run(service.submit(OWNER, REPO, "ios", edit_of_nine(&id))).is_err());
    // age the queued record by two hours.
    let path = home
        .path()
        .join("state/operations")
        .join(format!("{id}.json"));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(record["phase"], "queued");
    record["created"] = json!((chrono::Utc::now() - chrono::TimeDelta::hours(2)).to_rfc3339());
    ev_store::fs::replace(&path, record.to_string().as_bytes()).unwrap();
    fixture.world.lock().unwrap().read_status = None;
    // a restart: a new process over the same records.
    let restarted = super::tests::service(&fixture, home.path(), "t1");
    assert_eq!(run(restarted.recover()), 1);
    let status = run(restarted.operation(&id)).unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    assert_eq!(fixture.count("PATCH", "/repos/o/r/issues/comments/9"), 0);
}

#[test]
fn a_retained_status_is_withheld_once_the_repository_is_removed() {
    let fixture = Fixture::start(github);
    let home = home();
    fixture
        .world
        .lock()
        .unwrap()
        .comments
        .push(json!({"id": 9, "body": "theirs", "user": {"login": "owner"}}));
    let service = service(&fixture, home.path(), "t1");
    let applied_id = "a8".repeat(16);
    let applied = comment_request(&applied_id, "private words");
    let status = run(service.submit(OWNER, REPO, "ios", applied.clone())).unwrap();
    assert_eq!(status["phase"], "applied", "{status}");
    let conflict_id = "a9".repeat(16);
    let mut edit = edit_of_nine(&conflict_id);
    edit.expect = Some(writes::Expect {
        title: None,
        body: Some("original".into()),
    });
    let status = run(service.submit(OWNER, REPO, "ios", edit.clone())).unwrap();
    assert_eq!(status["current"]["body"], "theirs", "{status}");
    let writes = |fixture: &Fixture| {
        fixture.count("POST", "/repos/o/r/issues/7/comments")
            + fixture.count("PATCH", "/repos/o/r/issues/comments/9")
    };
    let before = writes(&fixture);

    configure(home.path(), &fixture.url, "t1", &[]);
    let lookups = [
        (&applied_id, run(service.operation(&applied_id))),
        (
            &applied_id,
            run(service.submit(OWNER, REPO, "ios", applied.clone())),
        ),
        (&conflict_id, run(service.operation(&conflict_id))),
        (
            &conflict_id,
            run(service.submit(OWNER, REPO, "ios", edit.clone())),
        ),
    ];
    for (id, lookup) in lookups {
        let error = lookup.expect_err("a removed repository shows nothing retained");
        assert!(
            !error.message.contains("private words") && !error.message.contains("theirs"),
            "{error:?}"
        );
        // an applied write is withheld, not refused: a client must not
        // take the denial for "nothing was sent".
        let code = if *id == applied_id {
            ErrorCode::Unavailable
        } else {
            ErrorCode::Forbidden
        };
        assert_eq!(error.code, code, "{id}: {error:?}");
    }
    assert_eq!(writes(&fixture), before, "no write while denied");

    // a replaced token is denied too.
    configure(home.path(), &fixture.url, "t2", &["o/r"]);
    let error = run(service.operation(&applied_id)).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable, "{error:?}");

    // the same configuration again shows it: the receipt was kept.
    configure(home.path(), &fixture.url, "t1", &["o/r"]);
    let again = run(service.operation(&applied_id)).unwrap();
    assert_eq!(again["receipt"]["body"], "private words", "{again}");
    assert_eq!(writes(&fixture), before);
}

fn writes_to(fixture: &Fixture) -> usize {
    let world = fixture.world.lock().unwrap();
    world
        .seen
        .iter()
        .filter(|(method, ..)| method != "GET")
        .count()
}

/// Records an edit of comment 9 at `fixture` and stops the server before
/// its claim, as a restart between the record and the request would.
fn queue_edit(fixture: &Fixture, home: &Home, id: &str) {
    fixture
        .world
        .lock()
        .unwrap()
        .comments
        .push(json!({"id": 9, "body": "old", "user": {"login": "owner"}}));
    fixture.world.lock().unwrap().hold_reads = true;
    run(async {
        let first = service(fixture, home.path(), "t1");
        let attempt = tokio::time::timeout(
            Duration::from_millis(800),
            first.submit(OWNER, REPO, "ios", edit_of_nine(id)),
        )
        .await;
        assert!(attempt.is_err(), "the read before the edit is held");
    });
    fixture.world.lock().unwrap().hold_reads = false;
}

#[test]
fn an_issue_update_does_not_edit_a_pull_request() {
    let fixture = Fixture::start(github);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let status = run(service.submit(
        OWNER,
        REPO,
        "mcp",
        OperationRequest {
            id: "e9".repeat(16),
            kind: "issue.update".into(),
            number: Some(3),
            state: Some("closed".into()),
            ..Default::default()
        },
    ))
    .unwrap();
    assert_eq!(status["phase"], "rejected");
    assert_eq!(writes_to(&fixture), 0);
}

#[test]
fn an_unreadable_target_does_not_let_an_issue_update_through() {
    fn upstream(world: &mut World, request: &Request, url: &str) -> Reply {
        if request.method == "GET" && request.path == "/repos/o/r/issues/3" {
            return Reply::Text(200, "not JSON".into());
        }
        github(world, request, url)
    }
    let fixture = Fixture::start(upstream);
    let home = home();
    let service = service(&fixture, home.path(), "t1");
    let error = run(service.submit(
        OWNER,
        REPO,
        "mcp",
        OperationRequest {
            id: "ea".repeat(16),
            kind: "issue.update".into(),
            number: Some(3),
            state: Some("closed".into()),
            ..Default::default()
        },
    ))
    .expect_err("the target may be a pull request");
    assert!(error.message.contains("unreadable"), "{}", error.message);
    assert_eq!(writes_to(&fixture), 0);
}

#[test]
fn github_mcp_status_never_dispatches_a_queued_operation() {
    let fixture = Fixture::start(github);
    let home = home();
    let id = "e3".repeat(16);
    queue_edit(&fixture, &home, &id);
    let service = service(&fixture, home.path(), "t1");
    let observed = run(service.observe_operation(OWNER, REPO, &id)).unwrap();
    assert_eq!(observed["phase"], "queued");
    assert_eq!(writes_to(&fixture), 0);
    assert_eq!(run(service.operation(&id)).unwrap()["phase"], "applied");
    assert_eq!(writes_to(&fixture), 1);
}

#[test]
fn a_moved_api_address_neither_sends_nor_settles_a_write() {
    let a = Fixture::start(github);
    let b = Fixture::start(github);
    let home = home();
    let queued = "e1".repeat(16);
    queue_edit(&a, &home, &queued);
    // a comment whose reply is lost, and that A does not list yet.
    let lost = "e2".repeat(16);
    {
        let mut world = a.world.lock().unwrap();
        world.after_apply = Some("drop");
        world.listed = Some(1);
    }
    let status = run(service(&a, home.path(), "t1").submit(
        OWNER,
        REPO,
        "ios",
        comment_request(&lost, "hi"),
    ))
    .unwrap();
    assert_eq!(status["phase"], "unknown", "{status}");
    let at_a = writes_to(&a);
    // B answers for the same token and repository, and lists what a search
    // would take for the lost comment's evidence.
    {
        let mut world = b.world.lock().unwrap();
        world
            .comments
            .push(json!({"id": 9, "body": "old", "user": {"login": "owner"}}));
        world.comments.push(json!({
            "id": 5, "body": format!("hi\n\n{}", marker(&lost)), "user": {"login": "owner"}
        }));
    }

    configure(home.path(), &b.url, "t1", &["o/r"]);
    let moved = Service::new(home.path().join(SETTINGS_FILE), home.path().join("state"));
    run(moved.recover());
    assert_eq!(writes_to(&b), 0, "nothing is sent to the new address");
    assert_eq!(
        b.count("GET", "/repos/o/r/issues/7/comments"),
        0,
        "the new address is no evidence"
    );
    let error = run(moved.operation(&lost)).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable, "{error:?}");
    assert_eq!(writes_to(&b), 0);

    // back at A: the queued edit was rejected, and the lost comment is
    // found there once A lists it.
    configure(home.path(), &a.url, "t1", &["o/r"]);
    a.world.lock().unwrap().listed = None;
    let back = Service::new(home.path().join(SETTINGS_FILE), home.path().join("state"));
    let status = run(back.operation(&queued)).unwrap();
    assert_eq!(status["phase"], "rejected", "{status}");
    let status = run(back.operation(&lost)).unwrap();
    assert_eq!(status["phase"], "applied", "{status}");
    assert_eq!(writes_to(&a), at_a, "nothing sent twice");
}

#[test]
fn a_queued_write_is_sent_after_a_restart_at_the_same_address() {
    let fixture = Fixture::start(github);
    let home = home();
    let id = "e3".repeat(16);
    queue_edit(&fixture, &home, &id);
    assert_eq!(writes_to(&fixture), 0);
    let restarted = service(&fixture, home.path(), "t1");
    assert_eq!(run(restarted.recover()), 1);
    let status = run(restarted.operation(&id)).unwrap();
    assert_eq!(status["phase"], "applied", "{status}");
    assert_eq!(fixture.count("PATCH", "/repos/o/r/issues/comments/9"), 1);
}

/// A stand-in GitHub CLI: a script that counts its runs in `runs`, waits
/// `hold` seconds, then prints `token` for `auth token --hostname github.com`.
fn fake_gh(home: &std::path::Path, token: &str, hold: u32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let program = home.join("gh");
    let runs = home.join("runs");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\necho run >> '{}'\nsleep {hold}\n[ \"$1 $2 $3 $4\" = 'auth token --hostname github.com' ] || exit 1\nprintf '%s\\n' '{token}'\n",
            runs.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    program
}

fn gh_runs(home: &std::path::Path) -> usize {
    std::fs::read_to_string(home.join("runs")).map_or(0, |s| s.lines().count())
}

/// Writes a file naming only the repositories, at GitHub.com.
fn configure_without_token(home: &std::path::Path) {
    ev_store::fs::replace(
        &home.join(SETTINGS_FILE),
        json!({"repositories": ["o/r"]}).to_string().as_bytes(),
    )
    .unwrap();
}

fn cli_service(home: &std::path::Path, program: PathBuf) -> Service {
    let mut service = Service::new(home.join(SETTINGS_FILE), home.join("state"));
    service.gh_programs = vec![home.join("missing-gh"), program];
    service
}

#[test]
fn explicit_cli_refresh_publishes_rotation_inside_normal_ttl() {
    let home = home();
    configure_without_token(home.path());
    let service = cli_service(home.path(), fake_gh(home.path(), "gho_a", 0));
    run(async {
        assert_eq!(service.gh_token(false).await.unwrap(), "gho_a");
        fake_gh(home.path(), "gho_b", 0);
        service.gh_token.lock().await.as_mut().unwrap().1 =
            Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        assert_eq!(service.gh_token(false).await.unwrap(), "gho_a");
        let (a, b) = tokio::join!(service.gh_token(true), service.gh_token(true));
        assert_eq!(a.unwrap(), "gho_b");
        assert_eq!(b.unwrap(), "gho_b");
        assert_eq!(service.gh_token(false).await.unwrap(), "gho_b");
    });
    assert_eq!(gh_runs(home.path()), 2);
}

/// A file without a token uses the GitHub CLI's login, asked once and
/// reused; a token in the file is used as it is, and the CLI not asked.
#[test]
fn a_file_without_a_token_uses_the_github_cli() {
    let home = home();
    configure_without_token(home.path());
    let service = cli_service(home.path(), fake_gh(home.path(), "gho_cli", 0));
    run(async {
        for _ in 0..2 {
            let settings = service
                .credentialed(service.settings().unwrap())
                .await
                .unwrap();
            assert_eq!(settings.token, "gho_cli");
        }
    });
    assert_eq!(gh_runs(home.path()), 1, "reused, not run per request");

    configure(home.path(), "https://api.github.com", "t-file", &["o/r"]);
    let settings = run(service.credentialed(service.settings().unwrap())).unwrap();
    assert_eq!(settings.token, "t-file");
    assert_eq!(gh_runs(home.path()), 1);
}

/// The CLI's login goes only to GitHub.com: a file that points elsewhere
/// needs its own token, refused before the CLI is asked or GitHub is.
#[test]
fn another_origin_needs_a_token_of_its_own() {
    let fixture = Fixture::start(github);
    let home = home();
    configure(home.path(), &fixture.url, "", &["o/r"]);
    let service = cli_service(home.path(), fake_gh(home.path(), "gho_cli", 0));
    let error = service
        .settings()
        .err()
        .expect("no token for another origin");
    assert!(error.to_string().contains("needs a token"), "{error}");
    let error = run(service.access(OWNER, REPO)).err().expect("refused");
    assert!(error.to_string().contains("needs a token"), "{error}");
    assert_eq!(gh_runs(home.path()), 0, "the CLI is not asked");
    assert_eq!(fixture.count("GET", "/user"), 0, "nothing is sent");
}

/// No token and no CLI login: the answer says how to give one, and the
/// failure stands for a while rather than being retried per request.
#[test]
fn no_token_and_no_cli_login_says_how_to_log_in() {
    let home = home();
    configure_without_token(home.path());
    let service = cli_service(home.path(), fake_gh(home.path(), "", 0));
    run(async {
        for _ in 0..2 {
            let error = service
                .credentialed(service.settings().unwrap())
                .await
                .err()
                .expect("no credential");
            assert!(error.to_string().contains("gh auth login"), "{error}");
        }
    });
    assert_eq!(gh_runs(home.path()), 1, "the failure is shared");
}

/// A CLI that hangs is stopped at its deadline, and concurrent requests
/// share that one ask; a request for an unlisted repository, which needs
/// no credential, is answered meanwhile.
#[test]
fn a_hung_cli_is_stopped_and_holds_up_nothing_else() {
    let home = home();
    configure_without_token(home.path());
    let mut service = cli_service(home.path(), fake_gh(home.path(), "gho_late", 30));
    service.gh_deadline = Duration::from_millis(1500);
    let service = Arc::new(service);
    run(async {
        let started = Instant::now();
        let asks: Vec<_> = (0..3)
            .map(|_| {
                let service = service.clone();
                tokio::spawn(async move { service.access(OWNER, REPO).await.err() })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let other = service
            .access(OWNER, "other")
            .await
            .err()
            .expect("unlisted");
        assert_eq!(other.code, ErrorCode::Forbidden, "{other}");
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "not held by the CLI"
        );
        for ask in asks {
            let error = ask.await.unwrap().expect("no credential in time");
            assert!(error.to_string().contains("did not answer"), "{error}");
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "stopped at its deadline"
        );
    });
    assert_eq!(gh_runs(home.path()), 1, "one ask for every request");
}

/// A secondary rate limit can arrive as a 403. Its headers or words make it
/// a temporary refusal, not a decision that the credential cannot read the
/// pull request.
#[test]
fn a_secondary_rate_limit_is_unavailable_before_a_forbidden_denial() {
    let answer = |status: StatusCode, headers: &[(&str, &str)], message: &str| {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                reqwest::header::HeaderValue::from_str(value).unwrap(),
            );
        }
        Answer {
            status,
            headers: map,
            body: json!({"message": message}),
        }
    };

    let retry_after = answer(
        StatusCode::FORBIDDEN,
        &[("retry-after", "60")],
        "You have exceeded a secondary rate limit",
    );
    assert_eq!(
        refusal(&retry_after, "the pull request").code,
        ErrorCode::Unavailable
    );

    let words = answer(
        StatusCode::FORBIDDEN,
        &[],
        "You have exceeded a secondary rate limit",
    );
    assert_eq!(
        refusal(&words, "the pull request").code,
        ErrorCode::Unavailable
    );

    let denied = answer(
        StatusCode::FORBIDDEN,
        &[],
        "Resource not accessible by integration",
    );
    assert_eq!(
        refusal(&denied, "the pull request").code,
        ErrorCode::Forbidden
    );
}
