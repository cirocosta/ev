use super::*;
use gpui::AppContext;

fn work(revision: u64, range: Range<usize>) -> Work {
    Work {
        source: None,
        edits: vec![],
        revision,
        range,
    }
}

#[test]
fn rejects_stale_viewport_and_revision() {
    let mut state = Highlighting {
        requested: Some((2, 10..20)),
        ..Highlighting::default()
    };
    assert!(!state.accept(
        ResultSet {
            revision: 2,
            range: 0..10,
            spans: vec![],
            ..ResultSet::default()
        },
        2
    ));
    assert!(!state.accept(
        ResultSet {
            revision: 1,
            range: 10..20,
            spans: vec![],
            ..ResultSet::default()
        },
        2
    ));
    assert!(state.accept(
        ResultSet {
            revision: 2,
            range: 10..20,
            spans: vec![],
            ..ResultSet::default()
        },
        2
    ));
}

#[test]
fn reset_invalidates_generation_and_request() {
    let mut state = Highlighting {
        requested: Some((1, 0..10)),
        ..Highlighting::default()
    };
    let generation = state.generation;
    state.reset();
    assert_ne!(state.generation, generation);
    assert!(state.requested.is_none());
    assert!(!state.accept(
        ResultSet {
            revision: 1,
            range: 0..10,
            spans: vec![],
            ..ResultSet::default()
        },
        1
    ));
}

#[test]
fn snapshot_supersedes_queued_edits() {
    let mut previous = work(1, 0..1);
    previous.edits.push(Change {
        range: 0..0,
        inserted: "old".into(),
    });
    let mut next = work(2, 0..3);
    next.source = Some("new".into());
    let merged = merge(previous, next, "new");
    assert_eq!(merged.source.as_deref(), Some("new"));
    assert!(merged.edits.is_empty());
}

#[test]
fn overflow_uses_latest_snapshot_without_replaying_edits() {
    let mut previous = work(1, 0..1);
    previous.source = Some("original".into());
    for _ in 0..MAX_EDITS {
        previous.edits.push(Change {
            range: 0..0,
            inserted: "x".into(),
        });
    }
    let mut next = work(2, 0..2);
    next.edits.push(Change {
        range: 0..0,
        inserted: "y".into(),
    });
    let merged = merge(previous, next, "latest");
    assert_eq!(merged.source.as_deref(), Some("latest"));
    assert!(merged.edits.is_empty());
    assert_eq!((merged.revision, merged.range), (2, 0..2));
}

#[test]
fn worker_edit_undo_roundtrip() {
    let worker = Worker::start(Language::Rust).unwrap();
    let text = "fn main() {}";
    let mut initial = work(1, 0..text.len());
    initial.source = Some(text.into());
    worker.submit(initial, text);
    let first = worker.results.recv_blocking().unwrap();
    let mut next = work(3, 0..text.len());
    next.edits.push(Change {
        range: 0..0,
        inserted: "// hi\n".into(),
    });
    next.edits.push(Change {
        range: 0..6,
        inserted: String::new(),
    });
    worker.submit(next, text);
    let last = worker.results.recv_blocking().unwrap();
    assert_eq!(format!("{:?}", first.spans), format!("{:?}", last.spans));
}

#[test]
fn missing_engine_publishes_plain_completion() {
    let pending = work(1, 0..10);
    let cancel = Arc::new(AtomicBool::new(false));
    assert_eq!(
        process(&mut None, &pending, Language::Rust, &cancel),
        vec![]
    );
}

#[test]
fn cancellation_prevents_initialization_and_edit_replay() {
    let cancel = Arc::new(AtomicBool::new(true));
    let mut pending = work(1, 0..1);
    pending.source = Some("fn main() {}".into());
    let mut engine = None;
    assert_eq!(
        process(&mut engine, &pending, Language::Rust, &cancel),
        vec![]
    );
    assert!(engine.is_none());
    cancel.store(false, Ordering::Relaxed);
    process(&mut engine, &pending, Language::Rust, &cancel);
    pending.source = None;
    pending.edits.push(Change {
        range: 0..0,
        inserted: "x".into(),
    });
    cancel.store(true, Ordering::Relaxed);
    process(&mut engine, &pending, Language::Rust, &cancel);
    assert_eq!(engine.unwrap().text(), "fn main() {}");
}

#[test]
fn merged_snapshot_keeps_subsequent_edits() {
    let mut previous = work(1, 0..1);
    previous.source = Some("fn main() {}".into());
    let mut next = work(2, 0..18);
    next.edits.push(Change {
        range: 0..0,
        inserted: "// hi\n".into(),
    });
    let merged = merge(previous, next, "// hi\nfn main() {}");
    let mut engine = None;
    process(
        &mut engine,
        &merged,
        Language::Rust,
        &Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(engine.unwrap().text(), "// hi\nfn main() {}");
}

#[gpui::test]
fn shebang_edits_redetect_language(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| FileEditor::new("print(1)\n".into(), 1, cx));
    editor.update(cx, |editor, cx| {
        editor.set_path("script", cx);
        assert_eq!(editor.highlighting.language, None);
        editor.buffer.splice(0..0, "#!/usr/bin/env python3\n");
        editor.request_highlighting(cx);
        assert_eq!(editor.highlighting.language, Some(Language::Python));
        editor.buffer.splice(0..22, "#!/bin/bash\n");
        editor.request_highlighting(cx);
        assert_eq!(editor.highlighting.language, Some(Language::Shell));
    });
}

#[gpui::test]
fn replacing_document_redetects_shebang(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| FileEditor::new("#!/usr/bin/python3\nprint(1)".into(), 1, cx));
    editor.update(cx, |editor, cx| {
        editor.set_path("script", cx);
        editor.replace("#!/bin/bash\necho hi".into(), 1, cx);
        assert_eq!(editor.highlighting.language, Some(Language::Shell));
        editor.replace("plain".into(), 1, cx);
        assert_eq!(editor.highlighting.language, None);
    });
}

#[gpui::test]
fn fixed_paths_keep_precedence_and_worker(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| FileEditor::new("#!/usr/bin/python3\nprint(1)".into(), 1, cx));
    editor.update(cx, |editor, cx| {
        for path in ["script.py", ".bashrc"] {
            editor.set_path(path, cx);
            let language = editor.highlighting.language;
            let generation = editor.highlighting.generation;
            let worker = editor.highlighting.worker.as_ref().unwrap().shared.clone();
            editor
                .buffer
                .splice(0..editor.buffer.row_end(0), "#!/bin/bash");
            editor.request_highlighting(cx);
            assert_eq!(editor.highlighting.language, language);
            assert_eq!(editor.highlighting.generation, generation);
            assert!(Arc::ptr_eq(
                &worker,
                &editor.highlighting.worker.as_ref().unwrap().shared
            ));
        }
    });
}

#[test]
fn detection_is_bounded_and_utf8_safe() {
    let text = format!("{}é\n#!/bin/bash", " ".repeat(255));
    assert_eq!(detection_line(&text).len(), 255);
    assert_eq!(detection_line("plain\n#!/bin/bash"), "plain");
    let mut state = Highlighting::default();
    state.set_path("script", &format!("#!{}python3", " ".repeat(256)));
    assert_eq!(state.language, None);
}

#[gpui::test]
fn same_language_edits_keep_worker_and_replacement_resets_replay(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| FileEditor::new("#!/bin/python3\nprint(1)".into(), 1, cx));
    editor.update(cx, |editor, cx| {
        editor.set_path("script.unknown", cx);
        let worker = editor.highlighting.worker.as_ref().unwrap().shared.clone();
        let generation = editor.highlighting.generation;
        editor.buffer.splice(0..14, "#!/usr/bin/env python3\n");
        editor.request_highlighting(cx);
        assert_eq!(editor.highlighting.generation, generation);
        assert!(Arc::ptr_eq(
            &worker,
            &editor.highlighting.worker.as_ref().unwrap().shared
        ));
        editor.replace("#!/usr/bin/python3\nprint(2)".into(), 1, cx);
        assert_eq!(editor.highlighting.language, Some(Language::Python));
        assert_ne!(editor.highlighting.generation, generation);
        assert!(worker.stop.load(Ordering::Relaxed));
        editor
            .buffer
            .splice(editor.text().len()..editor.text().len(), "\nprint(3)");
        assert_eq!(editor.buffer.take_syntax_changes().edits.len(), 1);
    });
}

#[gpui::test]
fn changing_and_removing_shebang_restarts_only_for_language_change(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| FileEditor::new("#!/bin/python3\nprint(1)".into(), 1, cx));
    editor.update(cx, |editor, cx| {
        editor.set_path("script", cx);
        let worker = editor.highlighting.worker.as_ref().unwrap().shared.clone();
        let generation = editor.highlighting.generation;
        editor
            .buffer
            .splice(0..editor.buffer.row_end(0), "#!/bin/bash");
        editor.request_highlighting(cx);
        assert_eq!(editor.highlighting.language, Some(Language::Shell));
        assert_ne!(editor.highlighting.generation, generation);
        assert!(worker.stop.load(Ordering::Relaxed));
        assert!(editor.buffer.take_syntax_changes().edits.is_empty());
        editor.buffer.splice(0..editor.buffer.row_end(0), "plain");
        editor.request_highlighting(cx);
        assert_eq!(editor.highlighting.language, None);
        assert!(editor.highlighting.worker.is_none());
        assert!(editor.highlighting.result.is_none());
    });
}

#[cfg(feature = "perf")]
#[test]
fn worker_sample_is_current_and_consumed_once() {
    let mut state = Highlighting {
        requested: Some((2, 10..20)),
        ..Highlighting::default()
    };
    assert!(state.accept(
        ResultSet {
            revision: 2,
            range: 10..20,
            sample: Some(crate::bench::Sample::default()),
            ..ResultSet::default()
        },
        2
    ));
    assert!(state.take_worker_sample(1).is_none());
    state.requested = Some((2, 20..30));
    assert!(state.take_worker_sample(2).is_none());
    state.requested = Some((2, 10..20));
    assert!(state.take_worker_sample(2).is_some());
    assert!(state.take_worker_sample(2).is_none());
}

#[test]
fn merged_inserted_bytes_are_bounded_independently_of_edit_count() {
    let mut previous = work(1, 0..1);
    previous.edits.push(Change {
        range: 0..0,
        inserted: "x".repeat(MAX_FILE / 2 + 1),
    });
    let mut next = work(2, 0..6);
    next.edits.push(Change {
        range: 0..0,
        inserted: "y".repeat(MAX_FILE / 2 + 1),
    });
    let merged = merge(previous, next, "latest");
    assert_eq!(merged.source.as_deref(), Some("latest"));
    assert!(merged.edits.is_empty());
    assert_eq!((merged.revision, merged.range), (2, 0..6));
}
