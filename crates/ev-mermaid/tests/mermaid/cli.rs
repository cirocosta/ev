use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "ev-mermaid-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, source: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, source).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn run(args: &[impl AsRef<OsStr>]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ev-mermaid"))
        .args(args)
        .output()
        .unwrap()
}

fn pipe(args: &[&str], source: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ev-mermaid"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(source).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn validates_all_inputs_with_file_and_line_diagnostics() {
    let dir = Scratch::new();
    let bad = dir.file("bad.mmd", "flowchart XX\nA --> B\n");
    let good = dir.file("café.mmd", "flowchart LR\nA --> B\n");
    let result = run(&[Path::new("validate"), &bad, &good]);
    assert_eq!(result.status.code(), Some(1));
    let err = String::from_utf8(result.stderr).unwrap();
    assert!(
        err.contains(&format!("{}: line 1:", bad.display())),
        "{err}"
    );
    assert!(
        err.contains(&format!("{}: accepted by ev's parser", good.display())),
        "{err}"
    );
    assert_eq!(result.stdout, b"");
}

#[test]
fn stdin_validation_and_conversion() {
    let source = b"flowchart LR\nA --> B\n";
    assert!(pipe(&["validate", "-"], source).status.success());
    let converted = pipe(&["convert", "-", "-"], source);
    assert!(converted.status.success());
    let svg = String::from_utf8(converted.stdout).unwrap();
    assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(svg.ends_with("</svg>"));
    assert_eq!(converted.stderr, b"");
}

#[test]
fn stdin_limit_counts_bytes_and_rejects_one_extra_byte() {
    let limit = ev_mermaid::source::MAX_SOURCE_BYTES;
    let mut source = String::from("flowchart LR\nA --> B\n%% ");
    source.push_str(&"é".repeat((limit - source.len()) / 'é'.len_utf8()));
    assert_eq!(source.len(), limit);
    let accepted = pipe(&["validate", "-"], source.as_bytes());
    assert!(
        accepted.status.success(),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );

    source.push('\n');
    let rejected = pipe(&["validate", "-"], source.as_bytes());
    assert_eq!(rejected.status.code(), Some(1));
    let err = String::from_utf8(rejected.stderr).unwrap();
    assert!(err.contains(&format!("longer than {limit} bytes")), "{err}");
}

#[test]
fn invalid_input_does_not_replace_output() {
    let dir = Scratch::new();
    let input = dir.file("diagram.mmd", "pie\n");
    let output = dir.file("diagram.svg", "keep me");
    let result = run(&[Path::new("convert"), &input, &output]);
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("pie diagrams are not supported")
    );
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "keep me");
}

#[test]
fn converts_files_and_replaces_existing_svg() {
    let dir = Scratch::new();
    let input = dir.file("diagram.mmd", "sequenceDiagram\nA->>B: Hello\n");
    let output = dir.file("diagram.svg", "old");
    assert!(
        run(&[Path::new("convert"), &input, &output])
            .status
            .success()
    );
    assert!(
        std::fs::read_to_string(output)
            .unwrap()
            .contains(">Hello</text>")
    );
}

#[test]
fn refuses_non_svg_output_without_writing() {
    let dir = Scratch::new();
    let input = dir.file("diagram.mmd", "flowchart LR\nA --> B\n");
    let output = dir.file("diagram.png", "keep me");
    assert_eq!(
        run(&[Path::new("convert"), &input, &output]).status.code(),
        Some(2)
    );
    assert_eq!(std::fs::read_to_string(output).unwrap(), "keep me");
}

#[test]
fn reports_read_decode_limit_and_write_errors() {
    let dir = Scratch::new();
    let invalid = dir.file("invalid.mmd", [0xff]);
    let missing = dir.0.join("missing.mmd");
    let oversized = dir.file(
        "large.mmd",
        vec![b'a'; ev_mermaid::source::MAX_SOURCE_BYTES + 1],
    );
    let result = run(&[Path::new("validate"), &missing, &invalid, &oversized]);
    assert_eq!(result.status.code(), Some(1));
    let err = String::from_utf8(result.stderr).unwrap();
    assert!(err.contains("missing.mmd:"));
    assert!(err.contains("input must be UTF-8"));
    assert!(err.contains("longer than 50000 bytes"));
    let good = dir.file("good.mmd", "flowchart LR\nA --> B\n");
    let unwritable = dir.0.join("absent/output.svg");
    assert_eq!(
        run(&[Path::new("convert"), &good, &unwritable])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(pipe(&["validate", "-"], b"\xff").status.code(), Some(1));
    assert_eq!(pipe(&["validate", "-"], b"").status.code(), Some(1));
}

#[test]
fn usage_help_and_version() {
    for args in [
        vec![],
        vec!["validate"],
        vec!["convert", "in"],
        vec!["wat"],
        vec!["validate", "-", "-"],
    ] {
        assert_eq!(run(&args).status.code(), Some(2), "{args:?}");
    }
    assert!(run(&["--help"]).status.success());
    assert_eq!(
        String::from_utf8(run(&["--version"]).stdout).unwrap(),
        "ev-mermaid 0.1.0\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn accepts_non_utf8_paths() {
    use std::os::unix::ffi::OsStringExt;
    let dir = Scratch::new();
    let input = dir
        .0
        .join(std::ffi::OsString::from_vec(b"diagram-\xff.mmd".to_vec()));
    std::fs::write(&input, "flowchart LR\nA --> B\n").unwrap();
    assert!(run(&[Path::new("validate"), &input]).status.success());
}

#[cfg(unix)]
#[test]
fn reports_stdout_failure() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ev-mermaid"))
        .args(["convert", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // close the reader before releasing stdin, so output cannot race it.
    drop(child.stdout.take());
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"flowchart LR\nA --> B\n")
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1));
}
