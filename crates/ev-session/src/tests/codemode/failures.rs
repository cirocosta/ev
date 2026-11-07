use super::*;

/// Runs one program over files holding "old", returning its outer message.
fn run(source: &str, files: &[&str]) -> (std::path::PathBuf, Manager, Arc<Session>, Value) {
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    for file in files {
        fs::write(root.join(file), "old").unwrap();
    }
    session.submit("client", input("run")).unwrap();
    done(&session);
    let result = outer(&session, "outer");
    (root, manager, session, result)
}

fn body(root: &std::path::Path, file: &str) -> String {
    fs::read_to_string(root.join(file)).unwrap()
}

#[test]
fn a_failed_program_names_what_completed_and_what_failed() {
    let source = r#"(do (call "edit_file" {"path":"a","old_string":"old","new_string":"new"})
                         (call "read_file" {"path":"a"})
                         (call "edit_file" {"path":"b","old_string":"absent","new_string":"new"})
                         (call "edit_file" {"path":"c","old_string":"old","new_string":"new"}))"#;
    let (root, manager, _session, result) = run(source, &["a", "b", "c"]);
    assert_eq!(result["failed"], true);
    let message = text(&result, "text");
    assert!(
        message.ends_with(
            "\ncompleted edit_file a\ncompleted read_file a\nfailed edit_file b: old_string was not found"
        ),
        "{message}"
    );
    assert_eq!(body(&root, "a"), "new");
    assert_eq!(body(&root, "c"), "old");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_evaluator_failure_and_deferred_reads_name_their_calls_too() {
    let source = r#"(do (call "write_file" {"path":"kept","content":"once"}) (get null "x"))"#;
    let (root, manager, _session, result) = run(source, &[]);
    let message = text(&result, "text");
    assert!(
        message.ends_with("\ncompleted write_file kept"),
        "{message}"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();

    let source = r#"(resolve [(defer "read_file" {"path":"missing"})])"#;
    let (root, manager, _session, result) = run(source, &[]);
    let message = text(&result, "text");
    assert!(
        message.contains("\nfailed read_file missing: "),
        "{message}"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_program_that_starts_nothing_lists_nothing() {
    let (root, manager, _session, result) = run("(get null \"x\")", &[]);
    let message = text(&result, "text");
    assert!(!message.contains("completed "), "{message}");
    assert!(!message.contains("\nfailed "), "{message}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
