use serde_json::json;

use super::*;

fn key(id: &str) -> SessionKey {
    SessionKey("mac".into(), id.into())
}

/// A saved workbench with session and terminal tabs and both draft shapes.
fn saved_file() -> Value {
    json!({
        "version": 1,
        "content": {
            "state": {
                "workbench": {
                    "columns": [
                        {"id": 1, "tabs": [["mac","a"], {"owner":["mac","a"],"id":"sh1"}],
                         "active": ["mac","a"], "width": 640.0},
                        {"id": 2, "tabs": [["mac","b"]],
                         "active": ["mac","b"], "width": 420.5}
                    ],
                    "focused": ["mac","a"],
                    "next_id": 3,
                    "groups": [{"owner":["mac","a"],"dock":["mac","b"]}]
                },
                "surfaces": [[["mac","a"], {"row": 41, "offset": 3.5, "tail": false,
                    "folds": {"activities": [], "compact": false, "setup": [1]}}]]
            },
            "drafts": {"mac/a": {"Inline": "half a thought"},
                       "mac/b": {"Payload": "abcdef"}}
        }
    })
}

fn parse(value: &Value) -> WorkbenchFile {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
fn current_workbench_reads_tabs_and_drafts() {
    let file = parse(&saved_file());
    let columns = &file.content.state.workbench.columns;
    assert_eq!(columns.len(), 2);
    assert_eq!(columns[0].tabs[0], Tab::Session(key("a")));
    assert_eq!(
        columns[0].tabs[1],
        Tab::Terminal {
            owner: key("a"),
            id: "sh1".into()
        }
    );
    assert_eq!(columns[1].tabs[0], Tab::Session(key("b")));
    assert_eq!(columns[1].active, Some(Tab::Session(key("b"))));
    assert_eq!(columns[1].width, 420.5);
    assert_eq!(file.content.state.workbench.next_id, 3);
    assert_eq!(file.content.state.workbench.groups[0].dock, Some(key("b")));
    assert_eq!(
        file.content.drafts["mac/a"],
        Draft::Inline("half a thought".into())
    );
    assert_eq!(
        file.content.drafts["mac/b"],
        Draft::Payload("abcdef".into())
    );
}

#[test]
fn canonical_references_do_not_parse_as_legacy_files_and_keep_unknown_fields() {
    let references = [
        json!({"file":{"machine":"mac","root":"/work","path":"src/../a.rs", "future":7}, "tab_color":"blue", "owner":["mac","a"], "changes":["mac","b"]}),
        json!({"view":{"kind":"details","session":["mac","a"],"future":7}, "tab_color":"blue", "owner":["mac","a"]}),
        json!({"view":{"kind":"timeline","session":["mac","a"]}, "changes":["mac","a"]}),
        json!({"view":{"kind":"files","machine":"mac","root":"/work"}}),
    ];
    for value in references {
        let tab: Tab = serde_json::from_value(value.clone()).unwrap();
        assert!(matches!(
            tab,
            Tab::FileReference { .. } | Tab::ViewReference { .. }
        ));
        assert_eq!(serde_json::to_value(tab).unwrap(), value);
    }
    for value in [
        json!({"view":{"kind":"future","session":["mac","a"],"config":[1,2]}, "owner":["mac","a"]}),
        json!({"file":{"machine":"mac","future_path":{"inode":8}}, "changes":["mac","a"]}),
    ] {
        let tab: Tab = serde_json::from_value(value.clone()).unwrap();
        assert!(matches!(tab, Tab::Other(_)));
        assert_eq!(serde_json::to_value(tab).unwrap(), value);
    }
}

#[test]
fn old_index_keyed_state_is_ignored_but_kept() {
    let file = parse(&saved_file());
    // nothing of the old shape became this viewer's state.
    assert!(file.content.state.sessions.is_empty());
    let written = serde_json::to_value(&file).unwrap();
    assert_eq!(
        written["content"]["state"]["surfaces"],
        saved_file()["content"]["state"]["surfaces"]
    );
}

#[test]
fn pull_request_tabs_keep_their_number_and_repository_identity() {
    let pull = |number: u64, repository: Option<(&str, &str)>| {
        let pull = match repository {
            Some((web_url, name)) => json!({
                "number": number,
                "repository": {"web_url": web_url, "owner": "example", "name": name}
            }),
            None => json!(number),
        };
        serde_json::from_value::<Tab>(json!({
            "view": {"kind":"review", "machine":"mac", "root":"/work", "pull": pull}
        }))
        .unwrap()
    };
    let github = Some(("https://github.com", "alpha"));
    assert!(pull(42, github).same_resource(&pull(42, github)));
    assert!(!pull(42, github).same_resource(&pull(41, github)));
    assert!(
        !pull(42, github).same_resource(&pull(42, Some(("https://github.com", "beta")))),
        "a known repository tells the same number apart"
    );
    // the host is the identity the web URL adds; the way it is written is not
    assert!(pull(42, github).same_resource(&pull(
        42,
        Some(("git@github.com:example/alpha.git", "alpha"))
    )));
    assert!(!pull(42, github).same_resource(&pull(42, Some(("https://github.example", "alpha")))));
    // a record written before the repository was kept does not contradict one
    assert!(pull(42, None).same_resource(&pull(42, github)));
    let elsewhere = serde_json::from_value::<Tab>(json!({
        "view": {"kind":"review", "machine":"mac", "root":"/other",
                 "pull": {"number":42,
                           "repository":{"web_url":"https://github.com","owner":"example","name":"alpha"}}}
    }))
    .unwrap();
    assert!(!pull(42, github).same_resource(&elsewhere));
    let repository = serde_json::from_value::<Tab>(json!({
        "view": {"kind":"review", "machine":"mac", "root":"/work"}
    }))
    .unwrap();
    assert!(!pull(42, github).same_resource(&repository));
    // a pulled record and its repository round-trip together
    assert_eq!(
        serde_json::to_value(pull(42, github)).unwrap(),
        json!({"view":{"kind":"review","machine":"mac","root":"/work",
                 "pull":{"number":42,"repository":{"web_url":"https://github.com",
                           "owner":"example","name":"alpha"}}}})
    );
    // the pull field is additive: an older record without it round-trips
    // exactly, with no new key written
    let old = serde_json::from_value::<Tab>(json!({
        "view": {"kind":"review", "machine":"mac", "root":"/work",
                 "commit":"abc"}
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&old).unwrap(),
        json!({
            "view": {"kind":"review", "machine":"mac", "root":"/work",
                     "commit":"abc"}
        })
    );
}

#[test]
fn switching_a_checkout_keeps_the_workspace_tab_identity() {
    let review = |root: &str, workspace: Option<&str>, commit: Option<&str>| {
        serde_json::from_value::<Tab>(json!({
            "view": {"kind":"review", "machine":"mac", "root":root,
                     "workspace":workspace, "commit":commit}
        }))
        .unwrap()
    };
    let original = review("/work", None, None);
    let switched = review("/work/api", Some("/work"), None);
    let standalone = review("/work/api", None, None);
    assert!(original.same_resource(&switched));
    assert!(!switched.same_resource(&standalone));
    assert!(
        review("/work/api", None, Some("commit")).same_resource(&review(
            "/work/api",
            Some("/work"),
            Some("commit")
        ))
    );
}

#[test]
fn a_rewrite_round_trips_the_workbench_envelope() {
    let mut expected = saved_file();
    // the only addition is this viewer's own (empty) versioned part.
    expected["content"]["state"]["sessions"] = json!({"v": 2, "items": {}});
    assert_eq!(
        serde_json::to_value(parse(&saved_file())).unwrap(),
        expected
    );
}

#[test]
fn folds_and_anchors_are_keyed_by_row_id_under_v2() {
    let mut file = WorkbenchFile::default();
    let state = file.content.state.sessions.entry(&key("a"));
    state.anchor = Some(Anchor {
        row: 18_446_744_073_709_551_615,
        offset: 12.5,
    });
    state.folds.expanded.extend([7, 70]);
    state.folds.collapsed.insert(9);
    let written = serde_json::to_value(&file).unwrap();
    assert_eq!(
        written["content"]["state"]["sessions"],
        json!({"v": 2, "items": {"mac/a": {
            "anchor": {"row": 18_446_744_073_709_551_615_u64, "offset": 12.5},
            "tail": false,
            "folds": {"expanded": [7, 70], "collapsed": [9]}
        }}})
    );
    // the old viewer's required fields are there even for a new file.
    assert_eq!(written["content"]["state"]["surfaces"], json!([]));
    assert_eq!(written["content"]["state"]["workbench"]["next_id"], 0);
    let again = parse(&written);
    assert_eq!(again, file);
    assert_eq!(
        again
            .content
            .state
            .sessions
            .get(&key("a"))
            .and_then(|s| s.anchor.as_ref())
            .map(|a| a.row),
        Some(u64::MAX)
    );
}

#[test]
fn another_sessions_version_reads_as_empty_and_is_preserved() {
    let mut value = saved_file();
    value["content"]["state"]["sessions"] = json!({"v": 3, "rows": {"x": 1}});
    let mut file = parse(&value);
    assert!(file.content.state.sessions.is_empty());
    assert_eq!(serde_json::to_value(&file).unwrap(), value);
    // the first change replaces it with this version's part.
    file.content.state.sessions.entry(&key("a")).tail = true;
    let written = serde_json::to_value(&file).unwrap();
    assert_eq!(written["content"]["state"]["sessions"]["v"], 2);
    // v1 of `sessions` (never written, but a version number) is foreign too.
    value["content"]["state"]["sessions"] = json!({"v": 1, "items": {"mac/a": {"tail": true}}});
    assert!(parse(&value).content.state.sessions.is_empty());
}

#[test]
fn saved_chips_and_unknown_session_fields_round_trip() {
    let key = key("a");
    let mut file = WorkbenchFile::default();
    let state = file.content.state.sessions.entry(&key);
    let chip = SavedChip {
        name: "shot.png".into(),
        attachment: None,
        incarnation: None,
        path: Some("/tmp/shot.png".into()),
    };
    state.attachments.push(chip.clone());
    state.extra.insert("later".into(), json!(7));

    let bytes = file.encode().unwrap();
    let back: WorkbenchFile = serde_json::from_slice(&bytes).unwrap();
    let state = back.content.state.sessions.get(&key).unwrap();
    assert_eq!(state.attachments, [chip]);
    assert_eq!(state.extra["later"], 7);
}

#[test]
fn unknown_tabs_and_fields_survive() {
    let mut value = saved_file();
    value["future"] = json!(1);
    value["content"]["more"] = json!({"a": 1});
    value["content"]["state"]["panels"] = json!([1, 2]);
    value["content"]["state"]["workbench"]["columns"][0]["pinned"] = json!(true);
    value["content"]["state"]["workbench"]["columns"][0]["tabs"][0] =
        json!({"browser": "https://example.com"});
    let file = parse(&value);
    assert_eq!(
        file.content.state.workbench.columns[0].tabs[0],
        Tab::Other(json!({"browser": "https://example.com"}))
    );
    let written = serde_json::to_value(&file).unwrap();
    assert_eq!(written["future"], 1);
    assert_eq!(written["content"]["more"], json!({"a": 1}));
    assert_eq!(written["content"]["state"]["panels"], json!([1, 2]));
    assert_eq!(
        written["content"]["state"]["workbench"]["columns"][0],
        value["content"]["state"]["workbench"]["columns"][0]
    );
}

#[test]
fn load_distinguishes_missing_ready_and_unusable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("view-workbench/workbench.json");
    assert_eq!(WorkbenchFile::load(&path), Loaded::Empty);
    atomic::write(&path, &WorkbenchFile::default().encode().unwrap()).unwrap();
    assert_eq!(WorkbenchFile::load(&path), Loaded::Ready(Box::default()));
    atomic::write(&path, b"{\"version\":2,\"content\":{\"state\":{}}}").unwrap();
    assert!(
        matches!(WorkbenchFile::load(&path), Loaded::Unusable(why) if why.contains("version 2"))
    );
    atomic::write(&path, b"{ torn").unwrap();
    assert!(matches!(WorkbenchFile::load(&path), Loaded::Unusable(_)));
    set_aside(&path).unwrap();
    assert!(!path.exists());
    assert_eq!(
        std::fs::read(dir.path().join("view-workbench/workbench.json.unusable")).unwrap(),
        b"{ torn"
    );
    assert_eq!(WorkbenchFile::load(&path), Loaded::Empty);
}

#[test]
fn encode_refuses_a_file_over_the_limit() {
    let mut file = WorkbenchFile::default();
    assert!(file.encode().is_ok());
    file.content
        .drafts
        .insert("mac/a".into(), Draft::Inline("x".repeat(LIMIT)));
    assert!(file.encode().unwrap_err().to_string().contains("4 MiB"));
}

#[test]
fn a_file_through_the_recorder_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("view-workbench/workbench.json");
    let mut file = parse(&saved_file());
    file.content
        .state
        .sessions
        .entry(&key("a"))
        .folds
        .collapsed
        .insert(5);
    let recorder = super::super::Recorder::with_delay(std::time::Duration::from_secs(30)).unwrap();
    recorder.put(&path, file.encode().unwrap()).unwrap();
    recorder.flush().unwrap();
    assert_eq!(WorkbenchFile::load(&path), Loaded::Ready(Box::new(file)));
}

#[test]
fn open_file_tabs_round_trip_with_no_text_and_unknown_fields_survive() {
    let mut value = saved_file();
    value["content"]["state"]["files"] = json!([
        {"session": ["mac","a"], "root": "/work", "path": "src/a.rs", "line": 12,
         "shown": true, "pinned": 1},
        {"session": ["mac","a"], "root": "", "path": "/tmp/x.txt"},
        {"nothing": "of ours"}
    ]);
    let file = parse(&value);
    let files = &file.content.state.files;
    assert_eq!(files.len(), 2, "an entry of another shape is skipped");
    assert_eq!(
        (files[0].path.as_str(), files[0].line, files[0].shown),
        ("src/a.rs", 12, true)
    );
    assert_eq!((files[1].line, files[1].shown), (0, false));
    let written = serde_json::to_value(&file).unwrap();
    let out = &written["content"]["state"]["files"];
    assert_eq!(out[0], value["content"]["state"]["files"][0]);
    assert_eq!(
        out[1],
        json!({"session": ["mac","a"], "root": "", "path": "/tmp/x.txt"}),
        "line and shown are written only when set"
    );
    // the rest of the file is as the old viewer wrote it
    assert_eq!(
        written["content"]["state"]["workbench"],
        value["content"]["state"]["workbench"]
    );
}

#[test]
fn a_file_without_open_files_writes_none() {
    let written = serde_json::to_value(parse(&saved_file())).unwrap();
    assert!(written["content"]["state"].get("files").is_none());
}

#[test]
fn a_recent_kind_keeps_its_stored_words() {
    for (kind, word) in [
        (RecentKind::Repository, "repository"),
        (RecentKind::Pull, "pull request"),
        (RecentKind::Ticket, "ticket"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), word);
        assert_eq!(
            serde_json::from_value::<RecentKind>(word.into()).unwrap(),
            kind
        );
    }
    // a word it does not know is a repository, not a lost record
    assert_eq!(
        serde_json::from_value::<RecentKind>("branch".into()).unwrap(),
        RecentKind::Repository
    );
}

#[test]
fn a_recent_source_saved_with_a_project_still_loads() {
    let saved = json!({"machine": "mac", "recent": [{
        "token": "acme/app", "label": "acme/app", "kind": "repository",
        "url": "https://github.com/acme/app.git", "project": "p1", "used": 3
    }]});
    let picks: HomePicks = serde_json::from_value(saved).unwrap();
    assert_eq!(picks.recent[0].token, "acme/app");
    assert_eq!(picks.recent[0].used, 3);
}
