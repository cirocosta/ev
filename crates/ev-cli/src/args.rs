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
    "on",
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
                // one --on chooses the pool; a second would silently win.
                if name == "on" && parsed.values.contains_key(name) {
                    return Err(Error::Usage(
                        "--on chooses one pool; give it once, with KEY=VALUE pairs joined by ,"
                            .into(),
                    ));
                }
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
        if parsed.has("pod") && parsed.has("on") {
            return Err(Error::Usage(
                "--pod and --on both choose the pod's pool; give one".into(),
            ));
        }
        if parsed.has("on") {
            parsed.pod_request()?;
        }
        if parsed.pod()
            && ["project", "project-retry", "cwd"]
                .iter()
                .any(|flag| parsed.has(flag))
        {
            return Err(Error::Usage(
                "--pod or --on runs the session in its own volume; it excludes --project and --cwd"
                    .into(),
            ));
        }
        if parsed.has("image") && !parsed.pod() {
            return Err(Error::Usage(
                "--image chooses the image of a --pod or --on session".into(),
            ));
        }
        if parsed.has("id") && !parsed.has("input") && !parsed.pod() {
            return Err(Error::Usage(
                "--id retries a session with --input, --pod, or --on".into(),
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

    /// Whether the session runs in a pod: `--pod` or `--on` asks for one.
    pub fn pod(&self) -> bool {
        self.has("pod") || self.has("on")
    }

    /// The pod `--pod NAME` or `--on` asks for, without its image. `--on`
    /// takes a pool's name, the same as `--pod`, or labels the server
    /// chooses a pool by, `key=value` pairs joined by `,`.
    pub fn pod_request(&self) -> Result<ev_client::PodRequest> {
        let mut request = ev_client::PodRequest::default();
        if self.has("pod") {
            self.get("pod").clone_into(&mut request.context);
            return Ok(request);
        }
        let on = self.get("on");
        if on.is_empty() {
            return Err(Error::Usage(
                "--on takes NAME or KEY=VALUE[,KEY=VALUE]".into(),
            ));
        }
        if !on.contains('=') {
            if on.contains(',') {
                return Err(Error::Usage(format!(
                    "--on {on}: name one pool, or choose by labels with KEY=VALUE[,KEY=VALUE]"
                )));
            }
            on.clone_into(&mut request.context);
            return Ok(request);
        }
        for pair in on.split(',') {
            let (key, value) = pair
                .split_once('=')
                .filter(|(key, value)| !key.is_empty() && !value.is_empty())
                .ok_or_else(|| {
                    Error::Usage(format!(
                        "--on takes NAME or KEY=VALUE[,KEY=VALUE]; got {pair:?}"
                    ))
                })?;
            if request.on.insert(key.into(), value.into()).is_some() {
                return Err(Error::Usage(format!("--on names {key} twice")));
            }
        }
        Ok(request)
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
        let args = parse(&[
            "--input",
            "api=git:/srv/app#main",
            "--input=web=git:/srv/site#main",
        ])
        .unwrap();
        assert_eq!(
            args.all("input"),
            ["api=git:/srv/app#main", "web=git:/srv/site#main"]
        );
        assert!(parse(&["--input", "api=git:/srv/app#main", "--cwd", "/tmp"]).is_err());
        assert!(parse(&["--input", "api=git:/srv/app#main", "--project", "app"]).is_err());
        assert!(parse(&["--id", "abc"]).is_err());
        assert!(parse(&["--pod", "kind-ev", "--cwd", "/tmp"]).is_err());
        assert!(parse(&["--image", "rust:1"]).is_err());
        assert!(parse(&["--pod", "kind-ev", "--image", "rust:1", "--id", "x"]).is_ok());
    }

    #[test]
    fn on_names_a_pool_or_chooses_one_by_labels() {
        let named = parse(&["--on", "gpu"]).unwrap();
        assert!(named.pod());
        let request = named.pod_request().unwrap();
        assert_eq!((request.context.as_str(), request.on.len()), ("gpu", 0));
        // the same request as --pod, and so the same identity.
        assert_eq!(
            request,
            parse(&["--pod", "gpu"]).unwrap().pod_request().unwrap()
        );
        let chosen = parse(&["--on=gpu=l4,arch=arm64", "--image", "rust:1", "--id", "x"]).unwrap();
        let request = chosen.pod_request().unwrap();
        assert_eq!(request.context, "");
        assert_eq!(
            request.on,
            BTreeMap::from([("arch".into(), "arm64".into()), ("gpu".into(), "l4".into())])
        );
        for (bad, expected) in [
            (
                vec!["--on", "gpu=l4,arm64"],
                "--on takes NAME or KEY=VALUE[,KEY=VALUE]; got \"arm64\"",
            ),
            (vec!["--on", "gpu="], "--on takes NAME or KEY=VALUE"),
            (vec!["--on", "=l4"], "--on takes NAME or KEY=VALUE"),
            (vec!["--on", "gpu=l4,"], "--on takes NAME or KEY=VALUE"),
            (vec!["--on", "gpu=l4,gpu=t4"], "--on names gpu twice"),
            (
                vec!["--on", "gpu", "--pod", "kind-ev"],
                "--pod and --on both choose",
            ),
            (
                vec!["--on", "gpu", "--cwd", "/tmp"],
                "--pod or --on runs the session",
            ),
            (vec!["--on", ""], "--on takes NAME or KEY=VALUE"),
            (vec!["--on="], "--on takes NAME or KEY=VALUE"),
            (
                vec!["--on", "gpu,cpu"],
                "--on gpu,cpu: name one pool, or choose by labels",
            ),
            (
                vec!["--on", "gpu=l4", "--on", "arch=arm64"],
                "--on chooses one pool; give it once",
            ),
            (
                vec!["--image", "rust:1"],
                "--image chooses the image of a --pod or --on session",
            ),
            (
                vec!["--id", "x"],
                "--id retries a session with --input, --pod, or --on",
            ),
        ] {
            let Err(Error::Usage(error)) = parse(&bad) else {
                panic!("accepted {bad:?}");
            };
            assert!(error.contains(expected), "{bad:?}: {error}");
        }
    }
}
