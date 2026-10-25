//! The image a checkout's dev container names: what its developers already
//! build and test in, so a pod session can start from it.
use std::path::Path;

/// Where dev container configurations live, in the order tools read them.
const FILES: [&str; 2] = [".devcontainer/devcontainer.json", ".devcontainer.json"];

/// The `image` of `directory`'s dev container and the file that names it.
/// A configuration that builds its own image from a Dockerfile names none.
pub fn image(directory: &Path) -> Option<(&'static str, String)> {
    let (file, text) = FILES
        .iter()
        .find_map(|file| Some((*file, std::fs::read_to_string(directory.join(file)).ok()?)))?;
    // editors on some systems start the file with a byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let value: serde_json::Value = serde_json::from_str(&plain(text)).ok()?;
    let image = value["image"].as_str()?.trim();
    // ${localEnv:...} and the like need a dev container tool to expand.
    if image.contains("${") {
        return None;
    }
    (!image.is_empty() && !image.chars().any(char::is_whitespace)).then(|| (file, image.to_owned()))
}

/// JSON from the JSON with comments that dev containers use: comments and
/// commas before a closing bracket are dropped, strings are kept as written.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                out.push(' ');
            }
            '}' | ']' => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.truncate(kept - 1);
                }
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_trailing_commas_are_dropped_but_strings_kept() {
        let text = r#"{
            // the image the team uses
            "name": "a // not a comment, /* nor this */",
            /* block
               comment */ "image": "rust:1.90",
            "features": {"x": [1, 2,],},
        }"#;
        let value: serde_json::Value = serde_json::from_str(&plain(text)).unwrap();
        assert_eq!(value["name"], "a // not a comment, /* nor this */");
        assert_eq!(value["image"], "rust:1.90");
        assert_eq!(value["features"]["x"], serde_json::json!([1, 2]));
    }

    #[test]
    fn images_come_from_either_file_and_never_from_builds() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(image(dir.path()), None);
        std::fs::write(
            dir.path().join(".devcontainer.json"),
            "\u{feff}{\"image\": \"node:22\"}",
        )
        .unwrap();
        assert_eq!(
            image(dir.path()),
            Some((".devcontainer.json", "node:22".into()))
        );
        std::fs::write(
            dir.path().join(".devcontainer.json"),
            r#"{"image": "${localEnv:IMAGE}"}"#,
        )
        .unwrap();
        assert_eq!(image(dir.path()), None);
        std::fs::create_dir(dir.path().join(".devcontainer")).unwrap();
        std::fs::write(
            dir.path().join(".devcontainer/devcontainer.json"),
            r#"{"build": {"dockerfile": "Dockerfile"}}"#,
        )
        .unwrap();
        assert_eq!(image(dir.path()), None);
    }
}
