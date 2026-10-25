use std::collections::{BTreeMap, BTreeSet};

use crate::{Error, Result};

const COMMON: &[&str] = &[
    "remote",
    "cwd",
    "provider",
    "model",
    "effort",
    "permissions",
    "project",
    "base",
    "project-retry",
    "input",
    "id",
    "pod",
    "docker",
    "image",
];

/// Options that may repeat, each occurrence adding a value.
const REPEATED: &[&str] = &["input"];

#[derive(Debug, Clone, Default)]
pub struct Args {
    pub words: Vec<String>,
    values: BTreeMap<String, String>,
    lists: BTreeMap<String, Vec<String>>,
    booleans: BTreeSet<String>,
    present: BTreeSet<String>,
}

impl Args {
    pub fn parse(input: &[String], values: &[&str], booleans: &[&str]) -> Result<Self> {
        Self::parse_options(input, values, booleans, true)
    }

    pub fn plain(input: &[String], values: &[&str], booleans: &[&str]) -> Result<Self> {
        Self::parse_options(input, values, booleans, false)
    }

    fn parse_options(
        input: &[String],
        values: &[&str],
        booleans: &[&str],
        common: bool,
    ) -> Result<Self> {
        let mut parsed = Self::default();
        let mut input = input.iter();
        let mut literal = false;
        while let Some(word) = input.next() {
            if literal || !word.starts_with('-') || word == "-" {
                parsed.words.push(word.clone());
                continue;
            }
            if word == "--" {
                literal = true;
                continue;
            }
            if matches!(word.as_str(), "--help" | "-h" | "-help") {
                return Err(Error::Help);
            }
            let flag = word.trim_start_matches('-');
            let (name, inline) = flag
                .split_once('=')
                .map_or((flag, None), |(name, value)| (name, Some(value)));
            parsed.present.insert(name.to_owned());
            if booleans.contains(&name) {
                match inline {
                    None | Some("true" | "1") => {
                        parsed.booleans.insert(name.to_owned());
                    }
                    Some("false" | "0") => {
                        parsed.booleans.remove(name);
                    }
                    Some(_) => {
                        return Err(Error::Usage(format!("--{name} requires true or false")));
                    }
                }
            } else if common && COMMON.contains(&name) || values.contains(&name) {
                let value = match inline {
                    Some(value) => value.to_owned(),
                    None => input
                        .next()
                        .cloned()
                        .ok_or_else(|| Error::Usage(format!("--{name} requires a value")))?,
                };
                if REPEATED.contains(&name) {
                    parsed
                        .lists
                        .entry(name.to_owned())
                        .or_default()
                        .push(value.clone());
                }
                parsed.values.insert(name.to_owned(), value);
            } else {
                return Err(Error::Usage(format!("unknown option --{name}")));
            }
        }
        parsed.check_combinations()?;
        Ok(parsed)
    }

    /// Reject flags that cannot go together.
    fn check_combinations(&self) -> Result<()> {
        let parsed = self;
        if !matches!(parsed.get("permissions"), "" | "ask" | "full-access") {
            return Err(Error::Usage(
                "--permissions must be full-access or ask".into(),
            ));
        }
        for name in ["project", "base", "project-retry"] {
            if parsed.has(name) && parsed.get(name).is_empty() {
                return Err(Error::Usage(format!("--{name} must not be empty")));
            }
        }
        if !parsed.get("project").is_empty() && parsed.has("cwd") {
            return Err(Error::Usage(
                "--project and --cwd are mutually exclusive".into(),
            ));
        }
        if parsed.has("input")
            && ["project", "project-retry", "cwd"]
                .iter()
                .any(|flag| parsed.has(flag))
        {
            return Err(Error::Usage(
                "--input builds the session's own volume; it excludes --project and --cwd".into(),
            ));
        }
        let guest = parsed.has("pod") || parsed.has("docker");
        if parsed.has("pod") && parsed.has("docker") {
            return Err(Error::Usage(
                "--pod and --docker each choose where tools run; pick one".into(),
            ));
        }
        if guest
            && ["project", "project-retry", "cwd"]
                .iter()
                .any(|flag| parsed.has(flag))
        {
            return Err(Error::Usage(
                "--pod and --docker run the session in its own volume; they exclude --project and --cwd"
                    .into(),
            ));
        }
        if parsed.has("image") && !guest {
            return Err(Error::Usage(
                "--image chooses the image of a --pod or --docker session".into(),
            ));
        }
        if parsed.has("id") && !parsed.has("input") && !guest {
            return Err(Error::Usage(
                "--id retries a session with --input, --pod or --docker".into(),
            ));
        }
        if parsed.has("base") && !parsed.has("project") {
            return Err(Error::Usage("--base requires --project".into()));
        }
        if parsed.has("project-retry")
            && [
                "project",
                "base",
                "cwd",
                "provider",
                "model",
                "effort",
                "permissions",
            ]
            .iter()
            .any(|flag| parsed.has(flag))
        {
            return Err(Error::Usage(
                "--project-retry cannot override the saved request".into(),
            ));
        }
        Ok(())
    }

    pub fn set_remote(&mut self, machine: String) {
        self.values.insert("remote".into(), machine);
    }

    pub fn get(&self, name: &str) -> &str {
        self.values.get(name).map_or("", String::as_str)
    }

    /// Every value of a repeated option, in order.
    pub fn all(&self, name: &str) -> &[String] {
        self.lists.get(name).map_or(&[], Vec::as_slice)
    }

    pub fn has(&self, name: &str) -> bool {
        self.present.contains(name)
    }

    pub fn flag(&self, name: &str) -> bool {
        self.booleans.contains(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(input: &[&str]) -> Result<Args> {
        Args::parse(
            &input
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>(),
            &["status"],
            &["top-level"],
        )
    }

    #[test]
    fn interleaved_flags_keep_literal_prompt_and_last_status() {
        let args = parse(&[
            "first",
            "--status",
            "idle",
            "second",
            "--status=closed",
            "--top-level",
            "--",
            "--model",
        ])
        .unwrap();
        assert_eq!(args.words, ["first", "second", "--model"]);
        assert_eq!(args.get("status"), "closed");
        assert!(args.flag("top-level"));
    }

    #[test]
    fn project_request_identity_cannot_be_overridden() {
        assert!(parse(&["--project", "ev", "--cwd", "/tmp"]).is_err());
        assert!(parse(&["--project-retry", "id", "--model", "model"]).is_err());
        assert!(parse(&["--base", "main"]).is_err());
    }

    #[test]
    fn inputs_repeat_and_exclude_other_workspaces() {
        let args = parse(&["--input", "api=app", "--input=web=site@abc"]).unwrap();
        assert_eq!(args.all("input"), ["api=app", "web=site@abc"]);
        assert!(parse(&["--input", "api=app", "--cwd", "/tmp"]).is_err());
        assert!(parse(&["--input", "api=app", "--project", "app"]).is_err());
        assert!(parse(&["--id", "abc"]).is_err());
        assert!(parse(&["--pod", "kind-ev", "--cwd", "/tmp"]).is_err());
        assert!(parse(&["--image", "rust:1"]).is_err());
        assert!(parse(&["--pod", "kind-ev", "--image", "rust:1", "--id", "x"]).is_ok());
        assert!(parse(&["--docker", "default", "--image", "rust:1", "--id", "x"]).is_ok());
        assert!(parse(&["--docker", "default", "--pod", "kind-ev"]).is_err());
    }
}
