use std::collections::{BTreeMap, BTreeSet};

use crate::{Error, Result};

const COMMON: &[&str] = &[
    "remote",
    "cwd",
    "provider",
    "model",
    "effort",
    "permissions",
    "input",
    "id",
    "pod",
    "on",
    "image",
];

pub fn help_flag(word: &str) -> bool {
    matches!(word, "--help" | "-h" | "-help")
}

#[derive(Debug, Clone, Default)]
pub struct Args {
    pub words: Vec<String>,
    /// Every `--input`, in order: only that option repeats.
    pub inputs: Vec<String>,
    values: BTreeMap<String, String>,
    booleans: BTreeSet<String>,
    present: BTreeSet<String>,
    /// Number of positional words before the actual `--` delimiter.
    literal_from: Option<usize>,
}

impl Args {
    pub fn parse(input: &[String], values: &[&str], booleans: &[&str]) -> Result<Self> {
        Self::parse_options(input, values, booleans, true, true)
    }

    /// The session flags, for a command that takes no prompt.
    pub fn promptless(input: &[String], values: &[&str], booleans: &[&str]) -> Result<Self> {
        Self::parse_options(input, values, booleans, true, false)
    }

    pub fn plain(input: &[String], values: &[&str], booleans: &[&str]) -> Result<Self> {
        Self::parse_options(input, values, booleans, false, false)
    }

    fn parse_options(
        input: &[String],
        values: &[&str],
        booleans: &[&str],
        common: bool,
        prompt: bool,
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
                parsed.literal_from = Some(parsed.words.len());
                literal = true;
                continue;
            }
            // commands that take a prompt see help only with no words around
            // it: a -h among them is prompt text the shell split, and usage on
            // stdout would pass for the answer.
            if help_flag(word)
                && (!prompt || parsed.words.is_empty() && input.as_slice().is_empty())
            {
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
                if name == "input" {
                    parsed.inputs.push(value.clone());
                }
                parsed.values.insert(name.to_owned(), value);
            } else {
                let hint = if prompt {
                    "; put -- before prompt text that starts with -"
                } else {
                    ""
                };
                return Err(Error::Usage(format!("unknown option {word}{hint}")));
            }
        }
        parsed.check_combinations()?;
        Ok(parsed)
    }

    /// Reject flags that cannot go together.
    fn check_combinations(&self) -> Result<()> {
        // an unset "$HOST" in a script must not run on this machine.
        for name in ["remote", "permissions", "cwd"] {
            if self.has(name) && self.get(name).is_empty() {
                return Err(Error::Usage(format!(
                    "--{name} is empty; give a value or leave it out"
                )));
            }
        }
        if self.has("permissions") && !ev_protocol::valid_permissions(self.get("permissions")) {
            return Err(Error::Usage(
                "--permissions must be full-access, ask or read-only".into(),
            ));
        }
        if self.has("input") && self.has("cwd") {
            return Err(Error::Usage(
                "--input builds the session's own volume; it excludes --cwd".into(),
            ));
        }
        if self.has("pod") && self.has("on") {
            return Err(Error::Usage(
                "--pod and --on both choose the pod's pool; give one".into(),
            ));
        }
        if self.has("on") {
            self.pod_request()?;
        }
        if self.pod() && self.has("cwd") {
            return Err(Error::Usage(
                "--pod or --on runs the session in its own volume; it excludes --cwd".into(),
            ));
        }
        if self.has("image") && !self.pod() {
            return Err(Error::Usage(
                "--image chooses the image of a --pod or --on session".into(),
            ));
        }
        Ok(())
    }

    /// Whether `--id` names a session to continue, not one to create or retry.
    pub fn continues(&self) -> bool {
        self.has("id") && !self.has("input") && !self.pod()
    }

    /// For commands that only start sessions: `--id` without an input or a
    /// pod has nothing to create.
    pub fn check_retry(&self) -> Result<()> {
        if self.continues() {
            return Err(Error::Usage(
                "--id retries a session with --input, --pod, or --on; ev ask --id ID PROMPT continues one"
                    .into(),
            ));
        }
        Ok(())
    }

    pub fn set_remote(&mut self, machine: String) {
        self.values.insert("remote".into(), machine);
    }

    /// Only a parsed separator (not a flag value) makes a prompt literal.
    pub fn literal_from(&self) -> Option<usize> {
        self.literal_from
    }

    pub fn get(&self, name: &str) -> &str {
        self.values.get(name).map_or("", String::as_str)
    }

    pub fn has(&self, name: &str) -> bool {
        self.present.contains(name)
    }

    pub fn last_count(&self) -> Result<Option<usize>> {
        if !self.has("last") {
            return Ok(None);
        }
        let digits = self.get("last").trim_start_matches('0');
        if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
            return Err(Error::Usage("--last requires a positive integer".into()));
        }
        // an oversized count includes every eligible row.
        Ok(Some(digits.parse().unwrap_or(usize::MAX)))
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
    fn the_literal_boundary_is_not_an_option_value() {
        let parsed = parse(&["--model", "--", "projects", "list"]).unwrap();
        assert_eq!(parsed.get("model"), "--");
        assert_eq!(parsed.literal_from(), None);
        let parsed = parse(&["--model", "m", "--", "projects", "list"]).unwrap();
        assert_eq!(parsed.literal_from(), Some(0));
        let parsed = parse(&["projects", "--", "list"]).unwrap();
        assert_eq!(parsed.literal_from(), Some(1));
    }

    #[test]
    fn permissions_takes_each_mode_and_no_other() {
        for mode in ["ask", "full-access", "read-only"] {
            let args = parse(&["--permissions", mode, "review"]).unwrap();
            assert_eq!(args.get("permissions"), mode);
        }
        for mode in ["readonly", "read_only", "write"] {
            let Err(Error::Usage(message)) = parse(&["--permissions", mode, "review"]) else {
                panic!("{mode} was accepted");
            };
            assert!(message.contains("read-only"), "{message}");
        }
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
    fn inputs_repeat_and_exclude_other_workspaces() {
        let args = parse(&[
            "--input",
            "api=git:/srv/app#main",
            "--input=web=git:/srv/site#main",
        ])
        .unwrap();
        assert_eq!(
            args.inputs,
            ["api=git:/srv/app#main", "web=git:/srv/site#main"]
        );
        assert!(parse(&["--input", "api=git:/srv/app#main", "--cwd", "/tmp"]).is_err());
        assert!(parse(&["--id", "abc"]).unwrap().continues());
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
        ] {
            let Err(Error::Usage(error)) = parse(&bad) else {
                panic!("accepted {bad:?}");
            };
            assert!(error.contains(expected), "{bad:?}: {error}");
        }
    }
}
