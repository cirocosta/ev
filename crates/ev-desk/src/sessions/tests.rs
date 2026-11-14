use std::time::Instant;

use super::*;

struct Fake {
    name: &'static str,
    sessions: Result<Vec<Summary>, String>,
}

impl Machine for Fake {
    fn name(&self) -> &str {
        self.name
    }

    fn list(&self) -> Result<Vec<Summary>, String> {
        self.sessions.clone()
    }

    fn follow(
        &self,
        _: &str,
        _: Duration,
        _: &mut dyn FnMut(Signal) -> ControlFlow<()>,
    ) -> Result<(), String> {
        Err("a fake does not follow".into())
    }
}

struct Fakes(Vec<(&'static str, Result<Vec<Summary>, String>)>);

impl Directory for Fakes {
    fn machines(&self) -> Result<Vec<Box<dyn Machine>>, String> {
        Ok(self
            .0
            .iter()
            .map(|(name, sessions)| {
                Box::new(Fake {
                    name,
                    sessions: sessions.clone(),
                }) as Box<dyn Machine>
            })
            .collect())
    }
}

fn at(text: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(text).unwrap()
}

fn session(id: &str, title: &str, parent: Option<&str>) -> Summary {
    Summary {
        id: id.into(),
        status: "idle".into(),
        updated: at("2026-11-13T21:26:58+00:00"),
        cwd: "/work/ev".into(),
        title: title.into(),
        parent: parent.map(Into::into),
    }
}

fn utc(time: DateTime<FixedOffset>) -> String {
    time.format("%m-%d %H:%M").to_string()
}

#[test]
fn the_listing_has_the_columns_the_old_command_printed() {
    let parent = "89abcdef0123456789abcdef01234567";
    let directory = Fakes(vec![
        (
            "mac",
            Ok(vec![
                session("0123456789abcdef0123456789abcdef", "Fix the parser", None),
                Summary {
                    status: "running".into(),
                    ..session("fedcba9876543210fedcba9876543210", "", Some(parent))
                },
            ]),
        ),
        ("lab", Err("connection refused".into())),
        ("empty", Ok(vec![])),
    ]);
    let text = render(&directory, &utc).unwrap();
    assert_eq!(
        text,
        "mac                0123456789ab  idle     11-13 21:26  /work/ev  Fix the parser\n\
         mac                fedcba987654  running  11-13 21:26  /work/ev    child of 89abcdef0123\n\
         lab                unreachable: connection refused\n"
    );
}

#[test]
fn an_empty_directory_prints_nothing() {
    assert_eq!(render(&Fakes(vec![]), &utc).unwrap(), "");
}

#[test]
fn a_directory_that_fails_is_an_error() {
    struct Down;
    impl Directory for Down {
        fn machines(&self) -> Result<Vec<Box<dyn Machine>>, String> {
            Err("local ev server: refused".into())
        }
    }
    assert_eq!(render(&Down, &utc), Err("local ev server: refused".into()));
}

#[test]
fn short_ids_are_twelve_characters() {
    assert_eq!(short("0123456789abcdef"), "0123456789ab");
    assert_eq!(short("abc"), "abc");
    assert_eq!(short(""), "");
    // by characters, not bytes.
    assert_eq!(
        short("ééééééééééééé"),
        "éééééééééééé".chars().take(12).collect::<String>()
    );
}

#[test]
fn a_session_is_found_by_prefix_on_the_machines_that_answer() {
    let directory = Fakes(vec![
        ("down", Err("refused".into())),
        (
            "mac",
            Ok(vec![
                session("aaaa1111", "one", None),
                session("aaaa2222", "two", None),
                session("bbbb1111", "three", None),
            ]),
        ),
        ("lab", Ok(vec![session("cccc1111", "four", None)])),
    ]);
    let machines = directory.machines().unwrap();
    let (machine, id) = find(&machines, "bbbb").unwrap();
    assert_eq!((machine.name(), id.as_str()), ("mac", "bbbb1111"));
    let (machine, id) = find(&machines, "cccc1111").unwrap();
    assert_eq!((machine.name(), id.as_str()), ("lab", "cccc1111"));
    assert_eq!(
        find(&machines, "aaaa").err(),
        Some("\"aaaa\" matches 2 sessions; give more of the id".into())
    );
    assert_eq!(
        find(&machines, "zzzz").err(),
        Some("no session \"zzzz\" on any machine".into())
    );
}

#[test]
fn the_real_directory_fails_cleanly_without_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let directory = LocalDirectory::new(dir.path().join("ev.sock"));
    let start = Instant::now();
    let error = render(&directory, &utc).unwrap_err();
    assert!(error.starts_with("local ev server: "), "{error}");
    assert!(start.elapsed() < Duration::from_secs(10));
}
