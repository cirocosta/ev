//! The skills ev ships, copied into `$EV_HOME/skills` when the server starts.
//!
//! People edit and delete skills there. A record of what ev last wrote tells
//! an untouched file, which follows the server's version, from one that is
//! no longer ev's to change.
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;

/// The digest of each file as ev last wrote it, by its path in the directory.
const RECORD: &str = ".ev-defaults.json";
/// Far above any skill ev ships, and above its record.
const MAX_BYTES: u64 = 1600 << 10;
const DEFAULTS: &[(&str, &str)] = &[
    (
        "ev-gh-babysit-pr/SKILL.md",
        include_str!("../skills/ev-gh-babysit-pr/SKILL.md"),
    ),
    (
        "ev-gh-fix-pr/SKILL.md",
        include_str!("../skills/ev-gh-fix-pr/SKILL.md"),
    ),
    (
        "ev-gh-review-pr/SKILL.md",
        include_str!("../skills/ev-gh-review-pr/SKILL.md"),
    ),
    (
        "ev-gh-submit-pr/SKILL.md",
        include_str!("../skills/ev-gh-submit-pr/SKILL.md"),
    ),
    (
        "ev-git-commit/SKILL.md",
        include_str!("../skills/ev-git-commit/SKILL.md"),
    ),
];

/// Installs or updates the default skills. A skill that fails does not stop
/// the others, and none stops the server.
pub(crate) fn install(config_dir: &Path) {
    for problem in install_from(&config_dir.join("skills"), DEFAULTS) {
        eprintln!("ev: default skills: {problem}");
    }
}

fn install_from(directory: &Path, defaults: &[(&str, &str)]) -> Vec<String> {
    let record_path = directory.join(RECORD);
    let mut record = match read_record(&record_path) {
        Ok(record) => record,
        // without it, an edited file cannot be told from an old one.
        Err(error) => return vec![format!("{}: {error}", record_path.display())],
    };
    let before = record.clone();
    let mut problems = Vec::new();
    for (name, text) in defaults {
        let path = directory.join(name);
        match install_file(&path, text, record.get(*name)) {
            Ok(Some(digest)) => {
                record.insert((*name).to_owned(), digest);
            }
            Ok(None) => {}
            Err(error) => problems.push(format!("{}: {error}", path.display())),
        }
    }
    if record != before
        && let Err(error) = write(
            &record_path,
            &serde_json::to_vec_pretty(&record).expect("a map of strings"),
        )
    {
        problems.push(format!("{}: {error}", record_path.display()));
    }
    problems
}

/// Writes `text` if the file is as ev left it, and returns the digest to
/// record. A recorded file that already holds `text` needs no write: the server
/// stopped before it saved the record. An unrecorded one is someone's copy.
fn install_file(path: &Path, text: &str, recorded: Option<&String>) -> Result<Option<String>> {
    let parent = path.parent().expect("a skill has a directory");
    let wanted = digest(text.as_bytes());
    // a link is someone's own arrangement, such as a checkout of the skill.
    if is_link(parent)? || is_link(path)? {
        return Ok(None);
    }
    let found = match ev_store::fs::read(path, MAX_BYTES) {
        Ok(bytes) => Some(digest(&bytes)),
        Err(ev_store::Error::Io(error)) if error.kind() == ErrorKind::NotFound => None,
        Err(ev_store::Error::Io(error)) => return Err(error),
        // too large, or not a plain file: nothing ev wrote.
        Err(_) => return Ok(None),
    };
    if recorded.is_some() && found.as_ref() == Some(&wanted) {
        return Ok(Some(wanted));
    }
    if found.as_ref() != recorded {
        return Ok(None);
    }
    write(path, text.as_bytes())?;
    Ok(Some(wanted))
}

fn is_link(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_symlink()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn read_record(path: &Path) -> Result<BTreeMap<String, String>> {
    match ev_store::fs::read(path, MAX_BYTES) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(Error::from),
        Err(ev_store::Error::Io(error)) if error.kind() == ErrorKind::NotFound => {
            Ok(BTreeMap::new())
        }
        Err(error) => Err(Error::other(error)),
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().expect("a file has a directory"))?;
    ev_store::fs::replace(path, bytes).map_err(Error::other)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const NAME: &str = "a/SKILL.md";

    #[test]
    fn an_untouched_skill_follows_the_server_and_a_changed_one_does_not() {
        let root = tempfile::tempdir().unwrap();
        let skills = root.path().join("home/skills");
        let file = skills.join(NAME);
        let install = |text: &str| assert_eq!(install_from(&skills, &[(NAME, text)]), [""; 0]);
        let read = || fs::read_to_string(&file).unwrap();

        install("one");
        assert_eq!(read(), "one");
        install("two");
        assert_eq!(read(), "two");

        // stopped after writing the skill, before saving the record.
        fs::write(&file, "three").unwrap();
        install("three");
        install("four");
        assert_eq!(read(), "four");

        fs::write(&file, "mine").unwrap();
        install("five");
        assert_eq!(read(), "mine");

        // put back as ev last wrote it, it is ev's again.
        fs::write(&file, "four").unwrap();
        install("five");
        assert_eq!(read(), "five");

        fs::remove_dir_all(file.parent().unwrap()).unwrap();
        install("five");
        install("six");
        assert!(!file.exists(), "a deleted skill stays deleted");
    }

    #[test]
    fn a_skill_ev_did_not_write_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let skills = root.path().join("skills");
        let own = root.path().join("own");
        fs::create_dir_all(skills.join("a")).unwrap();
        fs::create_dir_all(&own).unwrap();
        fs::write(skills.join(NAME), "mine").unwrap();
        std::os::unix::fs::symlink(&own, skills.join("b")).unwrap();
        let defaults = [(NAME, "ev"), ("b/SKILL.md", "ev"), ("c/SKILL.md", "ev")];
        assert_eq!(install_from(&skills, &defaults), [""; 0]);
        assert_eq!(fs::read_to_string(skills.join(NAME)).unwrap(), "mine");
        // nor is a copy someone made of the same text.
        assert_eq!(install_from(&skills, &[(NAME, "mine")]), [""; 0]);
        assert_eq!(install_from(&skills, &[(NAME, "next")]), [""; 0]);
        assert_eq!(fs::read_to_string(skills.join(NAME)).unwrap(), "mine");
        assert!(!own.join("SKILL.md").exists(), "not written through a link");
        assert!(skills.join("c/SKILL.md").exists());
    }

    #[test]
    fn a_file_ev_could_not_have_written_is_neither_read_through_nor_replaced() {
        let root = tempfile::tempdir().unwrap();
        for skill in ["a", "b"] {
            fs::create_dir(root.path().join(skill)).unwrap();
        }
        let large = "x".repeat(usize::try_from(MAX_BYTES).unwrap() + 1);
        fs::write(root.path().join(NAME), &large).unwrap();
        // opening a pipe with no writer would otherwise hold up the server.
        let pipe = root.path().join("b/SKILL.md");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let defaults = [(NAME, "ev"), ("b/SKILL.md", "ev"), ("c/SKILL.md", "ev")];
        assert_eq!(install_from(root.path(), &defaults), [""; 0]);
        assert_eq!(fs::read_to_string(root.path().join(NAME)).unwrap(), large);
        assert!(!fs::symlink_metadata(&pipe).unwrap().is_file());
        assert!(root.path().join("c/SKILL.md").exists());

        fs::write(root.path().join(RECORD), &large).unwrap();
        assert_eq!(install_from(root.path(), &defaults).len(), 1);
    }

    #[test]
    fn a_failure_is_reported_without_stopping_the_others() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("a"), "not a directory").unwrap();
        let problems = install_from(root.path(), &[(NAME, "ev"), ("b/SKILL.md", "ev")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(root.path().join("b/SKILL.md").exists());

        fs::write(root.path().join(RECORD), "{").unwrap();
        let problems = install_from(root.path(), &[("b/SKILL.md", "new")]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(
            fs::read_to_string(root.path().join("b/SKILL.md")).unwrap(),
            "ev"
        );
    }

    #[test]
    fn regression_submit_pr_orders_checks_and_readiness() {
        let text = include_str!("../skills/ev-gh-submit-pr/SKILL.md");
        assert!(text.contains("Merge marks a draft ready itself"));
        assert!(text.contains("call `mark_pull_ready` before waiting"));
        assert!(text.contains("`list_pull_requests` with `head:"));
        assert!(!text.contains("get_pull_ready_context"));
        assert!(!text.contains("Read the pull request back"));
    }

    #[test]
    fn every_skill_in_the_source_directory_is_shipped() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
        let mut found = Vec::new();
        for skill in fs::read_dir(source).unwrap() {
            let skill = skill.unwrap();
            for file in fs::read_dir(skill.path()).unwrap() {
                let name = skill.file_name().into_string().unwrap();
                let file = file.unwrap().file_name().into_string().unwrap();
                found.push(format!("{name}/{file}"));
            }
        }
        found.sort();
        let shipped: Vec<_> = DEFAULTS.iter().map(|(name, _)| *name).collect();
        assert_eq!(found, shipped);
        for (name, text) in DEFAULTS {
            let skill = name.split_once('/').unwrap().0;
            assert!(text.starts_with(&format!("---\nname: {skill}\ndescription: >\n")));
        }
    }
}
