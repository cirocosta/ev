//! Live checks use only loopback fixture pages and a fresh private browser profile.
use ev_browser::{Browser, Config, FailureKind, Request};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Fixture {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Fixture {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_millis(200)))
                            .unwrap();
                        stream
                            .set_write_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut bytes = Vec::new();
                        let mut buffer = [0; 1024];
                        while bytes.len() < 16 << 10
                            && !bytes.windows(4).any(|part| part == b"\r\n\r\n")
                        {
                            match stream.read(&mut buffer) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => bytes.extend_from_slice(&buffer[..n]),
                            }
                        }
                        let request = String::from_utf8_lossy(&bytes);
                        let Some(path) = request
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                        else {
                            continue;
                        };
                        let (body, headers) = page(path);
                        let mime = if path == "/svg" {
                            "image/svg+xml"
                        } else {
                            "text/html; charset=utf-8"
                        };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
                            body.len()
                        );
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("fixture listener: {error}"),
                }
            }
        });
        Self {
            address,
            stop,
            worker: Some(worker),
        }
    }
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}
fn page(path: &str) -> (&'static str, &'static str) {
    match path {
        "/keys" => (
            r##"<!doctype html><title>Keys</title><input id=target><div id=status></div>
<script>
const events = [];
for (const type of ["keydown","keyup"]) document.addEventListener(type, e => {
  events.push([e.type,e.key,e.code,e.ctrlKey,e.shiftKey]);
  document.querySelector("#status").textContent=JSON.stringify(events);
});
</script>"##,
            "",
        ),
        "/svg" => (
            r#"<svg xmlns="http://www.w3.org/2000/svg"><text x="10" y="20">Diagram text</text></svg>"#,
            "",
        ),
        "/two" => (
            r"<!doctype html><title>Second</title><h1>Second page</h1><script>console.log('second-loaded')</script>",
            "",
        ),
        "/popup" => (
            r"<!doctype html><title>Popup</title><script>alert('fixture popup')</script><h1>Popup ready</h1>",
            "",
        ),
        "/download" => (
            "fixture download",
            "Content-Disposition: attachment; filename=ev-fixture.txt\r\n",
        ),
        _ => (
            r#"<!doctype html><title>Fixture</title>
<label>Name<input id=name></label>
<label>Choice<select id=choice><option value=a>Alpha</option><option value=b>Beta</option></select></label>
<button id=run onclick="document.querySelector('#status').textContent=document.querySelector('#name').value+':'+document.querySelector('#choice').value;console.log('run-clicked');console.error('fixture-error')">Run</button>
<button id=popup onclick="window.open('/popup')">Popup</button>
<a id=next href=/two>Next</a><a id=download href=/download>Download</a>
<div id=status>Waiting</div><div style="height:3000px">Long page</div>"#,
            "",
        ),
    }
}
fn owner(directory: &std::path::Path) -> Browser {
    let chrome = std::env::var("EV_BROWSER_TEST_CHROME")
        .expect("set EV_BROWSER_TEST_CHROME to sandboxed Chrome");
    Browser::new(Config {
        directory: directory.into(),
        environment: BTreeMap::from([
            ("EV_BROWSER_CHROME".into(), chrome),
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), directory.to_string_lossy().into_owned()),
        ]),
    })
}
fn run(browser: &Browser, request: &Value) -> ev_browser::Observation {
    browser
        .execute(Request::parse(request).unwrap(), &AtomicBool::new(false))
        .unwrap_or_else(|error| panic!("{request}: {error}"))
}
fn reference(text: &str, label: &str) -> String {
    let line = text
        .lines()
        .find(|line| line.contains(label))
        .unwrap_or_else(|| panic!("missing {label}: {text}"));
    format!(
        "@{}",
        line.split("[ref=")
            .nth(1)
            .and_then(|part| part.split(']').next())
            .unwrap()
    )
}
fn tabs(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split_whitespace().find(|word| word.starts_with("tab")))
        .map(str::to_owned)
        .collect()
}

#[test]
#[ignore = "requires Chrome with a usable sandbox; set EV_BROWSER_TEST_CHROME"]
#[expect(
    clippy::too_many_lines,
    reason = "one live browser transaction checks cross-action state and ownership"
)]
fn sandboxed_browser_actions_keep_refs_tabs_waits_and_mutations_consistent() {
    let fixture = Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let browser = owner(directory.path());
    let opened = run(&browser, &json!({"action":"open","url":fixture.url("/")}));
    assert!(opened.text.contains("Name"), "{}", opened.text);
    let before = run(&browser, &json!({"action":"snapshot","interactive":true}));
    let button = reference(&before.text, "button \"Run\"");
    run(
        &browser,
        &json!({"action":"fill","selector":"#name","text":"Ada"}),
    );
    run(
        &browser,
        &json!({"action":"select","selector":"#choice","text":"Beta"}),
    );
    run(&browser, &json!({"action":"click","selector":button}));
    assert_eq!(
        run(&browser, &json!({"action":"read","selector":"#status"})).text,
        "Ada:b"
    );
    run(&browser, &json!({"action":"wait","text":"Ada:b"}));
    let timeout = browser
        .execute(
            Request::parse(&json!({"action":"wait","selector":"#missing","timeout_ms":30}))
                .unwrap(),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(timeout.kind, FailureKind::Local);
    assert_eq!(
        run(&browser, &json!({"action":"read","selector":"#status"})).text,
        "Ada:b"
    );
    assert!(
        run(&browser, &json!({"action":"console"}))
            .text
            .contains("run-clicked")
    );
    assert!(
        run(&browser, &json!({"action":"errors"}))
            .text
            .contains("fixture-error")
    );
    run(
        &browser,
        &json!({"action":"scroll","direction":"down","amount":600}),
    );
    run(
        &browser,
        &json!({"action":"viewport","width":640,"height":480}),
    );
    let shot = run(&browser, &json!({"action":"screenshot"}));
    let mut decoder = png::Decoder::new(std::io::Cursor::new(&shot.image));
    let header = decoder.read_header_info().unwrap();
    assert_eq!((header.width, header.height), (640, 480));
    run(
        &browser,
        &json!({"action":"open","url":fixture.url("/two")}),
    );
    assert!(
        browser
            .execute(
                Request::parse(&json!({"action":"click","selector":button})).unwrap(),
                &AtomicBool::new(false)
            )
            .is_err()
    );
    run(&browser, &json!({"action":"back"}));
    assert!(
        run(&browser, &json!({"action":"read"}))
            .text
            .contains("Name")
    );
    run(&browser, &json!({"action":"forward"}));
    run(&browser, &json!({"action":"reload"}));
    assert!(
        run(&browser, &json!({"action":"read"}))
            .text
            .contains("Second page")
    );
    run(
        &browser,
        &json!({"action":"tab_new","url":fixture.url("/")}),
    );
    let listing = run(&browser, &json!({"action":"tabs"}));
    let ids = tabs(&listing.text);
    assert_eq!(ids.len(), 2);
    assert!(listing.text.contains("Fixture"));
    run(&browser, &json!({"action":"tab_close","tab":ids[0]}));
    assert!(
        run(&browser, &json!({"action":"read"}))
            .text
            .contains("Name")
    );
    assert!(
        browser
            .execute(
                Request::parse(&json!({"action":"tab_close","tab":ids[1]})).unwrap(),
                &AtomicBool::new(false)
            )
            .is_err()
    );
    run(
        &browser,
        &json!({"action":"click","selector":"#download","snapshot":false}),
    );
    assert!(!directory.path().join("Downloads/ev-fixture.txt").exists());
    run(&browser, &json!({"action":"click","selector":"#popup"}));
    let listing = run(&browser, &json!({"action":"tabs"}));
    let popup = tabs(&listing.text)
        .into_iter()
        .find(|id| id != &ids[1])
        .expect("popup is listed");
    run(&browser, &json!({"action":"tab_switch","tab":popup}));
    assert!(
        run(&browser, &json!({"action":"read"}))
            .text
            .contains("Popup ready")
    );
    run(&browser, &json!({"action":"close"}));
    run(&browser, &json!({"action":"open","url":fixture.url("/")}));
    assert!(
        browser
            .execute(
                Request::parse(&json!({"action":"click","selector":button})).unwrap(),
                &AtomicBool::new(false)
            )
            .is_err()
    );
    run(
        &browser,
        &json!({"action":"open","url":fixture.url("/svg"),"snapshot":false}),
    );
    assert!(
        run(&browser, &json!({"action":"read"}))
            .text
            .contains("Diagram text")
    );
    browser.close();
}

#[test]
#[ignore = "requires Chrome with a usable sandbox; set EV_BROWSER_TEST_CHROME"]
fn closing_live_browser_interrupts_pending_wait_and_joins_owned_work() {
    let fixture = Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let browser = Arc::new(owner(directory.path()));
    run(&browser, &json!({"action":"open","url":fixture.url("/")}));
    let pending = browser.clone();
    let waiting = thread::spawn(move || {
        pending.execute(
            Request::parse(&json!({"action":"wait","selector":"#missing","timeout_ms":30000}))
                .unwrap(),
            &AtomicBool::new(false),
        )
    });
    thread::sleep(Duration::from_millis(100));
    let before = Instant::now();
    browser.close();
    assert!(waiting.join().unwrap().unwrap_err().is_transport());
    assert!(before.elapsed() < Duration::from_secs(3));
}

#[test]
#[ignore = "requires Chrome with a usable sandbox; set EV_BROWSER_TEST_CHROME"]
fn key_chords_reach_the_dom_with_canonical_keys_and_modifiers() {
    let fixture = Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let browser = owner(directory.path());
    run(
        &browser,
        &json!({"action":"open","url":fixture.url("/keys")}),
    );
    run(&browser, &json!({"action":"click","selector":"#target"}));
    let mut expected = Vec::new();
    for (chord, key, code, ctrl, shift) in [
        ("Escape", "Escape", "Escape", false, false),
        ("Esc", "Escape", "Escape", false, false),
        ("Control+Esc", "Escape", "Escape", true, false),
        ("Control++", "+", "Equal", true, false),
        ("Shift+/", "?", "Slash", false, true),
    ] {
        run(&browser, &json!({"action":"press","text":chord}));
        for event in ["keydown", "keyup"] {
            expected.push(json!([event, key, code, ctrl, shift]));
        }
        let got = run(&browser, &json!({"action":"read","selector":"#status"}));
        assert_eq!(
            serde_json::from_str::<Value>(&got.text).unwrap(),
            json!(expected),
            "{chord}"
        );
    }
}
