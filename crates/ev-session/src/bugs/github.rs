use super::{Candidate, PublicReport, check_cancel, validate_url};
use crate::{Result, SessionError, clip};
use ev_tools::shell::{OutputEncoding, OutputEnd};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io::Write,
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

/// All commands target the fixed public ev repository and use explicit host state.
pub struct GitHub {
    directory: PathBuf,
    environment: BTreeMap<String, String>,
    command: PathBuf,
}
impl GitHub {
    pub fn new(directory: PathBuf, environment: BTreeMap<String, String>) -> Self {
        Self {
            directory,
            environment,
            command: "gh".into(),
        }
    }
    #[cfg(test)]
    #[must_use]
    pub fn with_command(mut self, command: PathBuf) -> Self {
        self.command = command;
        self
    }
    pub fn candidates(&self, summary: &str, cancel: &AtomicBool) -> Result<Vec<Candidate>> {
        let query = format!(
            "q=repo:cirocosta/ev is:issue {}",
            serde_json::to_string(summary)?
        );
        let value = self.api(
            &[
                "--method",
                "GET",
                "search/issues",
                "-f",
                &query,
                "-f",
                "per_page=10",
            ],
            None,
            cancel,
        )?;
        if value["incomplete_results"].as_bool() != Some(false) {
            return Err(SessionError::unavailable(
                "GitHub issue search was incomplete",
            ));
        }
        let items = value["items"]
            .as_array()
            .ok_or_else(|| SessionError::invalid("GitHub returned unreadable issue search"))?;
        if items.len() > 10 {
            return Err(SessionError::invalid(
                "GitHub issue search exceeded its bound",
            ));
        }
        items
            .iter()
            .map(|item| {
                let url = item["html_url"].as_str().unwrap_or_default();
                validate_url(url)?;
                let number = item["number"]
                    .as_u64()
                    .filter(|number| *number > 0)
                    .ok_or_else(|| SessionError::invalid("GitHub issue has no valid number"))?;
                Ok(Candidate {
                    number,
                    title: clip(item["title"].as_str().unwrap_or_default(), 200).into(),
                    body: clip(item["body"].as_str().unwrap_or_default(), 2000).into(),
                })
            })
            .collect()
    }
    pub fn find(&self, id: &str, cancel: &AtomicBool) -> Result<Option<String>> {
        // Repository.issues excludes pull requests and includes both open
        // and closed issues. Walk oldest first so new issues append at the end.
        const QUERY: &str = "query($after: String, $first: Int!) {
            repository(owner: \"cirocosta\", name: \"ev\") {
                issues(first: $first, after: $after, states: [OPEN, CLOSED], orderBy: {field: CREATED_AT, direction: ASC}) {
                    nodes { body url }
                    pageInfo { hasNextPage endCursor }
                }
            }
        }";
        const PAGE_SIZE: usize = 50;
        if !crate::valid_id(id) {
            return Err(SessionError::invalid("invalid bug report identity"));
        }
        let marker = format!("<!-- ev-report:{id} -->");
        let mut after: Option<String> = None;
        let mut seen = HashSet::new();
        let mut first = PAGE_SIZE;
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            let input = json!({"query": QUERY, "variables": {"after": after, "first": first}});
            let value = match self.api_until(
                &["--method", "POST", "graphql"],
                Some(&input),
                cancel,
                until,
            )? {
                ApiOutput::Response(value) => value,
                ApiOutput::TooLarge if first > 1 => {
                    // Retry from the same cursor. Only a complete page may advance it.
                    first /= 2;
                    continue;
                }
                ApiOutput::TooLarge => return Err(output_bound_error()),
            };
            check_cancel(cancel)?;
            if value
                .get("errors")
                .is_some_and(|errors| !errors.as_array().is_some_and(Vec::is_empty))
            {
                return Err(SessionError::unavailable(
                    "GitHub issue listing was incomplete",
                ));
            }
            let connection = &value["data"]["repository"]["issues"];
            let issues = connection["nodes"]
                .as_array()
                .filter(|issues| issues.len() <= first)
                .ok_or_else(|| SessionError::invalid("GitHub returned an invalid issue page"))?;
            let page = &connection["pageInfo"];
            let more = page["hasNextPage"].as_bool().ok_or_else(|| {
                SessionError::invalid("GitHub issue page is missing pagination metadata")
            })?;
            let mut found = None;
            for issue in issues {
                let body = issue["body"]
                    .as_str()
                    .ok_or_else(|| SessionError::invalid("GitHub issue body is missing"))?;
                let url = issue["url"]
                    .as_str()
                    .ok_or_else(|| SessionError::invalid("GitHub issue URL is missing"))?;
                validate_url(url)?;
                if body.contains(&marker) {
                    found = Some(url.to_owned());
                }
            }
            if found.is_some() || !more {
                return Ok(found);
            }
            let next = page["endCursor"]
                .as_str()
                .filter(|cursor| !issues.is_empty() && !cursor.is_empty() && cursor.len() <= 1024)
                .filter(|cursor| seen.insert((*cursor).to_owned()))
                .ok_or_else(|| SessionError::invalid("GitHub issue pagination did not advance"))?;
            after = Some(next.to_owned());
            // An exceptional page should not shrink the rest of the scan.
            first = (first * 2).min(PAGE_SIZE);
        }
    }
    pub fn publish(&self, report: &PublicReport, cancel: &AtomicBool) -> Result<String> {
        if !crate::valid_id(&report.id)
            || !report
                .body
                .contains(&format!("<!-- ev-report:{} -->", report.id))
            || report.title.is_empty()
            || report.title.len() > 150
            || report.body.len() > 16 << 10
        {
            return Err(SessionError::invalid(
                "public bug issue needs bounded text and its report marker",
            ));
        }
        let input = json!({"title":report.title,"body":report.body});
        let value = self.api(
            &["--method", "POST", "repos/cirocosta/ev/issues"],
            Some(&input),
            cancel,
        )?;
        let url = value["html_url"].as_str().unwrap_or_default();
        validate_url(url)?;
        Ok(url.into())
    }
    fn api(&self, args: &[&str], input: Option<&Value>, cancel: &AtomicBool) -> Result<Value> {
        self.api_until(
            args,
            input,
            cancel,
            Instant::now() + Duration::from_secs(20),
        )?
        .into_response()
    }
    fn api_until(
        &self,
        args: &[&str],
        input: Option<&Value>,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<ApiOutput> {
        check_cancel(cancel)?;
        let until = deadline.min(Instant::now() + Duration::from_secs(20));
        if Instant::now() >= until {
            return Err(SessionError::unavailable("GitHub request timed out"));
        }
        ev_store::fs::private_dir(&self.directory).map_err(crate::error::dirty_as_invalid)?;
        let temporary = input.map(|_| {
            self.directory
                .join(format!(".ev-bug-{}.json", crate::new_id()))
        });
        let _cleanup = Cleanup(temporary.clone());
        if let (Some(value), Some(path)) = (input, temporary.as_ref()) {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            file.write_all(&serde_json::to_vec(value)?)?;
        }
        let mut arguments = vec![
            self.command.to_string_lossy().into_owned(),
            "api".into(),
            "--hostname".into(),
            "github.com".into(),
        ];
        arguments.extend(args.iter().map(|arg| (*arg).to_owned()));
        if let Some(path) = &temporary {
            // gh runs in the directory, so a relative directory would
            // otherwise be applied twice.
            let name = path.file_name().unwrap_or(path.as_os_str());
            arguments.extend(["--input".into(), name.to_string_lossy().into_owned()]);
        }
        let command = format!(
            "{} 2>/dev/null",
            arguments
                .iter()
                .map(|arg| quote(arg))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let manager = ev_tools::shell::Manager::for_machine_output(self.environment.clone());
        let mut observation = manager
            .run(&command, &self.directory, Duration::ZERO, cancel)
            .map_err(|_| request_error())?;
        let mut output = String::new();
        loop {
            if observation.truncated || output.len() + observation.output.len() > 8 << 20 {
                return Ok(ApiOutput::TooLarge);
            }
            if observation.output_encoding == OutputEncoding::Lossy {
                return Err(SessionError::invalid("GitHub returned non-UTF-8 output"));
            }
            output.push_str(&observation.output);
            if !observation.running && observation.exit_code != Some(0) {
                return Err(request_error());
            }
            match observation.output_end {
                OutputEnd::Eof if !observation.running => break,
                OutputEnd::Aborted => {
                    return Err(SessionError::unavailable(
                        "GitHub command output was incomplete; its mutation outcome may be unknown",
                    ));
                }
                _ => {}
            }
            let remaining = until.saturating_duration_since(Instant::now());
            if cancel.load(std::sync::atomic::Ordering::Acquire) || remaining.is_zero() {
                return Err(SessionError::unavailable(
                    "GitHub request cancelled or timed out; its mutation outcome may be unknown",
                ));
            }
            observation = manager
                .poll(
                    &observation.id,
                    remaining.min(Duration::from_millis(10)),
                    cancel,
                )
                .map_err(|_| request_error())?;
        }
        check_cancel(cancel)?;
        if Instant::now() >= until {
            return Err(SessionError::unavailable("GitHub request timed out"));
        }
        serde_json::from_str(&output)
            .map(ApiOutput::Response)
            .map_err(|_| SessionError::invalid("GitHub returned unreadable JSON"))
    }
}
enum ApiOutput {
    Response(Value),
    TooLarge,
}

impl ApiOutput {
    fn into_response(self) -> Result<Value> {
        match self {
            Self::Response(value) => Ok(value),
            Self::TooLarge => Err(output_bound_error()),
        }
    }
}

fn output_bound_error() -> SessionError {
    SessionError::unavailable("GitHub response exceeded its output bound")
}

fn request_error() -> SessionError {
    SessionError::unavailable(
        "GitHub request failed; check gh authentication on the executing server",
    )
}
fn quote(argument: &str) -> String {
    format!("'{}'", argument.replace('\'', "'\\''"))
}
struct Cleanup(Option<PathBuf>);
impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}
#[cfg(test)]
pub(super) fn fixture_command(directory: &std::path::Path, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = directory.join("fake-gh");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_marker_listing_walks_issues_and_rejects_partial_pages() {
        let root = std::env::temp_dir().join(format!("ev-gh-listing-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let id = "a".repeat(32);
        let page = |body: &str, has_next, cursor| {
            json!({"data":{"repository":{"issues":{"nodes":[{
                "body":body,"url":"https://github.com/cirocosta/ev/issues/42"
            }],"pageInfo":{"hasNextPage":has_next,"endCursor":cursor}}}}})
        };
        std::fs::write(
            root.join("first"),
            page("other", true, "second").to_string(),
        )
        .unwrap();
        let old_rest: Vec<_> = (0..50)
            .map(|_| json!({"pull_request":{},"body":"PR"}))
            .collect();
        std::fs::write(root.join("old-rest"), json!(old_rest).to_string()).unwrap();
        let second = root.join("second");
        let command = fixture_command(
            &root,
            r#"#!/bin/sh
    if [ "$1 $2 $3 $4 $5 $6" = 'api --hostname github.com --method GET repos/cirocosta/ev/issues' ]; then
        cat ../old-rest
        exit 0
    fi
    [ "$1 $2 $3 $4 $5 $6 $7" = 'api --hostname github.com --method POST graphql --input' ] || exit 11
    grep -Fq 'issues(first: $first, after: $after,' "$8" || exit 12
    grep -Fq 'pullRequests' "$8" && exit 13
    case "$(cat "$8")" in
        *'"after":null'*) cat ../first ;;
        *'"after":"second"'*)
            [ "$(cat ../second)" != "exit 15" ] || exit 15
            cat ../second ;;
        *) exit 14 ;;
    esac
    "#,
        );
        let github =
            GitHub::new(root.join("private"), std::env::vars().collect()).with_command(command);
        let cancel = AtomicBool::new(false);
        std::fs::write(
            &second,
            page(&format!("<!-- ev-report:{id} -->"), false, "last").to_string(),
        )
        .unwrap();
        assert_eq!(
            github.find(&id, &cancel).unwrap().as_deref(),
            Some("https://github.com/cirocosta/ev/issues/42")
        );

        std::fs::write(&second, page("other", false, "last").to_string()).unwrap();
        assert_eq!(github.find(&id, &cancel).unwrap(), None);

        let mut partial = page("other", false, "last");
        partial["errors"] = json!([{"message":"partial response"}]);
        for invalid in [
            partial,
            json!({"data":{"repository":null}}),
            page("other", true, "second"),
        ] {
            std::fs::write(&second, invalid.to_string()).unwrap();
            assert!(github.find(&id, &cancel).is_err());
        }
        std::fs::write(&second, "exit 15").unwrap();
        assert!(github.find(&id, &cancel).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn report_marker_retries_large_pages_at_the_same_cursor() {
        let root = std::env::temp_dir().join(format!("ev-gh-large-page-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let id = "a".repeat(32);
        let page = |body: &str, has_next, cursor| {
            json!({"data":{"repository":{"issues":{"nodes":[{
                "body":body,"url":"https://github.com/cirocosta/ev/issues/42"
            }],"pageInfo":{"hasNextPage":has_next,"endCursor":cursor}}}}})
        };
        for (name, value) in [
            ("first", page("other", true, "second")),
            ("second", page("other", true, "third")),
            (
                "third",
                page(&format!("<!-- ev-report:{id} -->"), false, "last"),
            ),
        ] {
            std::fs::write(root.join(name), value.to_string()).unwrap();
        }
        let mut oversized = page("other", true, "third");
        oversized["data"]["repository"]["issues"]["nodes"] = json!(
            (0..50)
                .map(|_| json!({
                    "body": "\0".repeat(32 << 10),
                    "url": "https://github.com/cirocosta/ev/issues/21"
                }))
                .collect::<Vec<_>>()
        );
        let oversized = oversized.to_string();
        assert!(oversized.len() > 8 << 20);
        std::fs::write(root.join("oversized"), oversized).unwrap();
        let command = fixture_command(
            &root,
            r#"#!/bin/sh
    [ "$1 $2 $3 $4 $5 $6 $7" = 'api --hostname github.com --method POST graphql --input' ] || exit 11
    if grep -Fq '"after":null' "$8"; then
        echo initial >> ../calls
        cat ../first
    elif grep -Fq '"after":"second"' "$8"; then
        if grep -Fq '"first":25' "$8" && [ ! -f ../always-big ]; then
            echo second-small >> ../calls
            cat ../second
        else
            echo second-overflow >> ../calls
            cat ../oversized
        fi
    elif grep -Fq '"after":"third"' "$8"; then
        grep -Fq '"first":50' "$8" || exit 12
        echo third-normal >> ../calls
        cat ../third
    else
        exit 13
    fi
    "#,
        );
        let github =
            GitHub::new(root.join("private"), std::env::vars().collect()).with_command(command);
        let cancel = AtomicBool::new(false);
        assert_eq!(
            github.find(&id, &cancel).unwrap().as_deref(),
            Some("https://github.com/cirocosta/ev/issues/42")
        );
        assert_eq!(
            std::fs::read_to_string(root.join("calls")).unwrap(),
            "initial\nsecond-overflow\nsecond-small\nthird-normal\n"
        );

        std::fs::write(root.join("always-big"), "").unwrap();
        std::fs::remove_file(root.join("calls")).unwrap();
        assert!(github.find(&id, &cancel).is_err());
        let calls = std::fs::read_to_string(root.join("calls")).unwrap();
        assert_eq!(calls.matches("second-overflow\n").count(), 6);
        assert!(!calls.contains("third-normal"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn machine_json_waits_for_stdout_after_parent_exit() {
        assert_eq!(gated_machine_json(false).unwrap(), json!({"text":"café"}));
    }

    #[test]
    fn machine_json_can_cancel_while_waiting_for_eof() {
        assert_eq!(
            gated_machine_json(true).unwrap_err().message,
            "GitHub request cancelled or timed out; its mutation outcome may be unknown"
        );
    }

    fn gated_machine_json(cancel_while_waiting: bool) -> Result<Value> {
        use std::sync::{Arc, atomic::Ordering, mpsc};
        let root = std::env::temp_dir().join(format!("ev-gh-eof-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let command = fixture_command(
            &root,
            r#"#!/bin/sh
        printf '{"text":"caf'
        (
            i=0
            while [ ! -f ../release ] && [ "$i" -lt 500 ]; do i=$((i+1)); sleep .01; done
            [ -f ../release ] && printf '\303\251"}'
        ) &
        touch ../prefix
        exit 0
        "#,
        );
        let github = GitHub::new(
            root.join("private"),
            BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        )
        .with_command(command);
        let (tx, rx) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let worker = std::thread::spawn(move || {
            tx.send(github.api(&[], None, &worker_cancel)).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        while !root.join("prefix").exists() {
            assert!(Instant::now() < deadline, "fake command never wrote prefix");
            std::thread::sleep(Duration::from_millis(1));
        }
        // Keep the output deliberately withheld for ten old 100ms observer
        // waits. Returning an error before the gate is released is a failure.
        let early = rx.recv_timeout(Duration::from_secs(1)).ok();
        if cancel_while_waiting {
            cancel.store(true, Ordering::Release);
        } else {
            std::fs::write(root.join("release"), b"").unwrap();
        }
        let returned_early = early.is_some();
        let result = early.unwrap_or_else(|| rx.recv_timeout(Duration::from_secs(5)).unwrap());
        worker.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        eprintln!("returned before gate={returned_early}, result={result:?}");
        assert!(!returned_early);
        result
    }

    #[test]
    fn machine_json_rejects_invalid_utf8_in_a_json_string() {
        let root = std::env::temp_dir().join(format!("ev-gh-utf8-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let command = fixture_command(
            &root,
            r#"#!/bin/sh
        printf '{"text":"caf\377"}'
        "#,
        );
        let github = GitHub::new(
            root.join("private"),
            BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        )
        .with_command(command);
        let result = github.api(&[], None, &AtomicBool::new(false));
        // A literal, correctly encoded replacement character is legitimate
        // text. Reject decoding loss, not the appearance of that character.
        fixture_command(
            &root,
            r#"#!/bin/sh
        printf '{"text":"caf\357\277\275"}'
        "#,
        );
        let valid = github.api(&[], None, &AtomicBool::new(false));
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(
            result.unwrap_err().message,
            "GitHub returned non-UTF-8 output"
        );
        assert_eq!(valid.unwrap(), json!({"text":"caf�"}));
    }

    #[test]
    fn machine_json_does_not_parse_a_valid_prefix_before_eof_at_deadline() {
        let root = std::env::temp_dir().join(format!("ev-gh-deadline-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let command = fixture_command(
            &root,
            r#"#!/bin/sh
        printf '{"text":"valid"}'
        ( sleep 5 ) &
        exit 0
        "#,
        );
        let github = GitHub::new(
            root.join("private"),
            BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        )
        .with_command(command);
        let result = github.api_until(
            &[],
            None,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_millis(350),
        );
        std::fs::remove_dir_all(root).unwrap();
        let Err(error) = result else {
            panic!("valid prefix accepted before EOF")
        };
        assert_eq!(
            error.message,
            "GitHub request cancelled or timed out; its mutation outcome may be unknown"
        );
    }

    #[test]
    fn machine_json_rejects_a_complete_valid_response_from_failed_command() {
        let root = std::env::temp_dir().join(format!("ev-gh-exit-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        let command = fixture_command(
            &root,
            r#"#!/bin/sh
        printf '{"text":"valid"}'
        exit 7
        "#,
        );
        let github = GitHub::new(
            root.join("private"),
            BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        )
        .with_command(command);
        let result = github.api(&[], None, &AtomicBool::new(false));
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(result.unwrap_err(), request_error());
    }
}
