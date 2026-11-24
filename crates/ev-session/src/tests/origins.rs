//! A session's discovered directory facts, with the repository origin
//! taken from the per-directory cache, equal fresh discovery.
use super::*;
use crate::origins::{Origins, fresh, without_user_git_config};

fn git(directory: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

/// What creating a session in `cwd` records, discovered now and without
/// any cache.
fn discovered(manager: &Manager, id: &str, cwd: &str) -> Value {
    let mut description = json!({"id": id, "cwd": cwd,
        "settings": serde_json::to_value(settings_for_test()).unwrap(),
        "parent": Value::Null});
    manager
        .discover_with(&mut description, |cwd| fresh(cwd).0)
        .unwrap();
    description
}

fn created(manager: &Manager, cwd: &str) -> Value {
    let id = new_id();
    let session = manager
        .create(&id, cwd, Vec::new(), settings_for_test(), None)
        .unwrap();
    let mut header = session.events()[0]["session"].clone();
    let incarnation = header
        .as_object_mut()
        .unwrap()
        .remove("incarnation")
        .unwrap();
    assert!(crate::valid_id(incarnation.as_str().unwrap()));
    assert_eq!(header, discovered(manager, &id, cwd));
    header
}

/// Rewrite `path` in place, keeping its inode and size, and back-date it
/// first so the rewrite changes its times on any clock.
fn rewrite(path: &Path, from: &str, to: &str) {
    assert_eq!(from.len(), to.len());
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    drop(file);
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains(from));
    fs::write(path, text.replace(from, to)).unwrap();
}

#[test]
fn a_create_sees_instructions_skills_and_origin_changed_since_the_last() {
    if !without_user_git_config(
        "tests::origins::a_create_sees_instructions_skills_and_origin_changed_since_the_last",
    ) {
        return;
    }
    let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
    let work = root.join("work");
    let skill = work.join(".agents/skills/probe/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    fs::write(work.join("AGENTS.md"), "use tabs").unwrap();
    fs::write(&skill, "---\nname: probe\ndescription: first\n---\nbody").unwrap();
    git(&work, &["init", "-q"]);
    git(
        &work,
        &["remote", "add", "origin", "https://a.example/one.git"],
    );
    let mut manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    // trust stamps at once; the margin for coarse clocks has its own test.
    Arc::get_mut(&mut manager.0).unwrap().origins = Origins::new(Duration::ZERO);
    let cwd = work.to_str().unwrap();
    let first = created(&manager, cwd);
    assert_eq!(first["repository"], "a.example/one");
    assert!(manager.origins.lookup(cwd).1, "the origin is cached");
    // a create from the cache records what the first one did.
    let mut again = created(&manager, cwd);
    again["id"] = first["id"].clone();
    assert_eq!(again, first);

    rewrite(&work.join("AGENTS.md"), "tabs", "taps");
    rewrite(&skill, "first", "fresh");
    rewrite(&work.join(".git/config"), "one.git", "two.git");
    let second = created(&manager, cwd);
    assert!(text(&second, "instructions").contains("use taps"));
    assert_eq!(second["skills"][0]["description"], "fresh");
    assert_eq!(second["repository"], "a.example/two");
    fs::remove_dir_all(root).unwrap();
}
