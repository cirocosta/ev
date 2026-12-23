//! Local preview policy is read on creation, independent of server
//! settings, and invalid settings become a preview error.

use std::sync::Arc;

use crate::common::{Fixture, Rig, calm, journal_titled};
use crate::md_preview::toggle;
use ev_desk::app::Setup;
use ev_desk::settings::store::preview_limits;
use ev_live::row::document::{self, Limits};
use ev_live::{Batch, BoxFuture, DirectoryUpdate, FileContent, FileReadError, SessionKey, Source};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

struct Files(Fixture);

impl Source for Files {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        self.0.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        self.0.watch(cancel, out)
    }

    fn read_file(
        &self,
        _: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<FileContent, FileReadError>> {
        Box::pin(async move {
            Ok(FileContent {
                path,
                content: "```mermaid\nflowchart LR\nA --> B\n```".into(),
                version: "v1".into(),
                git_head: None,
            })
        })
    }
}

fn rig(path: &std::path::Path) -> Rig {
    let source = Files(Fixture::parse(&journal_titled("Docs", &[("hi", "hello")])));
    let mut setup = Setup::new(Arc::new(source));
    setup.files.settings = Some(path.to_path_buf());
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(ev_live::Firehose::new(calm()));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.desk().open_file("README.md", 0);
    rig.settle("file loaded", |desk| {
        desk.file_tabs()
            .shown_tab()
            .is_some_and(|t| *t.host.phase() == ev_desk::document::Phase::Ready)
    });
    rig
}

fn answered(rig: &mut Rig) {
    rig.settle("preview answer consumed", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.shown().is_some() && !p.asking())
    });
    rig.pump();
}

#[test]
fn preview_settings_keep_partial_defaults_and_reject_invalid_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    assert_eq!(preview_limits(&path).unwrap(), Limits::default());
    assert!(!path.exists());
    std::fs::write(
        &path,
        r#"{"model":false,"preview":{"max_mermaid_diagrams":3}}"#,
    )
    .unwrap();
    let limits = preview_limits(&path).unwrap();
    assert_eq!(
        limits,
        Limits {
            max_mermaid_diagrams: 3,
            ..Limits::default()
        }
    );
    let diagram = "```mermaid\nflowchart LR\nA --> B\n```\n\n";
    assert_eq!(
        document::derive_with_limits(&diagram.repeat(4), limits)
            .err()
            .as_deref(),
        Some("more than 3 Mermaid diagrams")
    );
    for invalid in [
        "null",
        "[]",
        r#"{"max_mermaid_diagrams":-1}"#,
        r#"{"max_mermaid_bytes":1.5}"#,
        r#"{"max_mermaid_marks":"100"}"#,
    ] {
        std::fs::write(&path, format!("{{\"preview\":{invalid}}}")).unwrap();
        assert!(preview_limits(&path).is_err(), "{invalid}");
    }
}

#[test]
fn zero_count_refuses_and_a_new_preview_reloads_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{"preview":{"max_mermaid_diagrams":0}}"#).unwrap();
    let mut rig = rig(&path);
    toggle(&mut rig);
    answered(&mut rig);
    assert_eq!(
        rig.desk().shown_preview().and_then(|p| p.failed()),
        Some("Preview unavailable: more than 0 Mermaid diagrams. Use Edit.")
    );
    std::fs::write(&path, r#"{"preview":{"max_mermaid_bytes":0}}"#).unwrap();
    let revision = {
        let tab = rig.desk().shown_preview_editor_mut().expect("file");
        let doc = tab.host.editor_mut().document_mut();
        let cx = ev_edit::doc::Cx::default();
        doc.key(
            &ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::char('i')),
            &cx,
        );
        doc.text_event(&ev_host::TextEvent::Commit("\n".into()), &cx);
        doc.key(
            &ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Escape),
            &cx,
        );
        doc.buffer().revision()
    };
    rig.nudge();
    rig.settle("the edited preview keeps its loaded policy", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.shown() == Some(revision) && !p.asking())
    });
    assert_eq!(
        rig.desk().shown_preview().and_then(|p| p.failed()),
        Some("Preview unavailable: more than 0 Mermaid diagrams. Use Edit.")
    );
    let preview = rig.desk().views().shown.unwrap();
    let editor = rig.desk().preview_source(preview).unwrap();
    rig.desk().close_view(preview);
    rig.desk().show_file(editor);
    rig.nudge();
    toggle(&mut rig);
    answered(&mut rig);
    let preview = rig.desk().shown_preview().expect("preview");
    assert_eq!(preview.failed(), None);
    assert!(preview.document().pieces.iter().any(|p| matches!(p, document::Piece::Notice(s) if &**s == "diagram exceeds 0 bytes; showing source")));
}

#[test]
fn invalid_settings_are_a_preview_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{"preview":{"max_mermaid_marks":false}}"#).unwrap();
    let mut rig = rig(&path);
    toggle(&mut rig);
    answered(&mut rig);
    assert!(
        rig.desk()
            .shown_preview()
            .and_then(|p| p.failed())
            .is_some_and(
                |s| s.starts_with("Preview unavailable: Invalid preview settings:")
                    && s.ends_with(". Use Edit.")
            )
    );
}
