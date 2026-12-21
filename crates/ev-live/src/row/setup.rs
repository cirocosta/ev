//! The line that says how a session's sources become its workspace: what
//! is under way, then what the session works on.

use std::fmt::Write as _;

use ev_protocol::{Entry, Input, Item, Setup, Transcript, VolumeInput};

use super::model::{Fold, Row, RowBody, SetupLine, SetupState, SourcesLine};
use super::tools::duration;

/// Sources a settled line names before it counts the rest.
const NAMED: usize = 3;

/// The setup of a session that was given sources.
fn sourced(transcript: &Transcript) -> Option<&Setup> {
    match transcript.entries.first()? {
        Entry::Setup(setup) if !setup.sources.is_empty() => Some(setup),
        _ => None,
    }
}

/// The first message of a session with sources, from when it is queued
/// until its turn holds it: the feed shows it as sent, not as waiting.
pub(crate) fn opening(transcript: &Transcript) -> Option<&Input> {
    sourced(transcript)?;
    // a turn records its message after its start
    let before = transcript.turns().next().is_none_or(|turn| {
        turn.end.is_none()
            && !turn.is_human_shell()
            && turn.calls.is_empty()
            && !has_message(&turn.items)
    });
    let first = transcript.state.queue().first()?;
    (before && transcript.turn_count() <= 1 && !first.compact && first.voice.is_none())
        .then_some(first)
}

fn has_message(items: &[Item]) -> bool {
    items.iter().any(|item| matches!(item, Item::User { .. }))
}

/// Whether the session's first message carries the line under it.
pub(super) fn carried(transcript: &Transcript) -> bool {
    transcript
        .turns()
        .next()
        .is_some_and(|turn| has_message(&turn.items))
}

/// The line under item `at` of turn `entry`, when that is the session's
/// first message.
pub(super) fn under(
    transcript: &Transcript,
    (entry, at): (usize, usize),
    items: &[Item],
    machine: &str,
) -> Option<RowBody> {
    let setup = sourced(transcript)?;
    let first = transcript.turn_entries().next() == Some(entry) && !has_message(&items[..at]);
    first.then(|| line(setup, machine))
}

pub(super) fn line(setup: &Setup, machine: &str) -> RowBody {
    let state = if setup.failed {
        SetupState::Failed
    } else if setup.end.is_some() {
        SetupState::Ready
    } else {
        SetupState::Pending
    };
    let error = setup.error.as_ref();
    RowBody::Setup(SetupLine {
        cwd: setup.path.as_str().into(),
        repository: setup.repository.as_str().into(),
        branch: setup.branch.as_str().into(),
        state,
        error: error.map(|e| {
            if setup.sources.is_empty() {
                format!("{}: {}", e.phase, e.message).into()
            } else {
                e.message.as_str().into()
            }
        }),
        sources: (!setup.sources.is_empty()).then(|| {
            let mut text = headline(&setup.sources, state, setup.resolved.is_some());
            if state == SetupState::Ready && !machine.is_empty() {
                let _ = write!(text, " \u{b7} {machine}");
            }
            SourcesLine {
                text: text.into(),
                detail: detail(setup).into(),
                since: setup.start,
            }
        }),
    })
}

/// The rows of a session that is still being asked for: its first
/// message and the line under it, as the session's own feed draws them.
/// `step` is what the server said last; `error` is why it refused.
pub fn requested(
    message: &str,
    inputs: &[VolumeInput],
    (step, error): (Option<&str>, Option<&str>),
    since: ev_protocol::Time,
    revision: u32,
) -> Vec<Row> {
    let mut pieces = Vec::new();
    super::items::message(message, &[], &mut pieces);
    let text = match (error, step) {
        (Some(_), _) => "Could not start the session".into(),
        (None, Some(step)) => step.into(),
        (None, None) => headline(inputs, SetupState::Pending, false).into(),
    };
    let line = RowBody::Setup(SetupLine {
        cwd: "".into(),
        repository: "".into(),
        branch: "".into(),
        state: if error.is_some() {
            SetupState::Failed
        } else {
            SetupState::Pending
        },
        error: error.map(Into::into),
        sources: Some(SourcesLine {
            text,
            detail: "".into(),
            since,
        }),
    });
    pieces.push(super::items::piece(u64::MAX - 1, 0, Fold::None, line));
    let mut rows = Vec::new();
    let mut clock = revision;
    let id = super::RowId::of(super::Kind::Setup, 0);
    super::layout::materialize(&mut clock, id, 1, pieces, &[], &mut rows);
    rows
}

fn headline(inputs: &[VolumeInput], state: SetupState, resolved: bool) -> String {
    let what = || match inputs {
        [one] if !resolved => fetched(one),
        [one] if !one.commit.is_empty() => short(&one.commit).to_owned(),
        [one] => one.name.clone(),
        [one, two] => format!("{} and {}", one.name, two.name),
        _ => format!("{} sources", inputs.len()),
    };
    // a commit is checked out; an issue or a copied directory is only put
    // in place
    let commits = inputs.iter().any(|input| !input.commit.is_empty());
    match (state, resolved) {
        (SetupState::Ready, _) => settled(inputs),
        (SetupState::Pending, false) => format!("Fetching {}", what()),
        (SetupState::Pending, true) if commits => format!("Checking out {}", what()),
        (SetupState::Pending, true) => format!("Preparing {}", what()),
        (SetupState::Failed, false) => format!("Could not fetch {}", what()),
        (SetupState::Failed, true) if commits => format!("Could not check out {}", what()),
        (SetupState::Failed, true) => format!("Could not prepare {}", what()),
    }
}

/// `main from GitHub`, `pull request #12 from GitHub`, `ABC-1 from Jira`.
fn fetched(input: &VolumeInput) -> String {
    let number = |url: &str| last(url).to_owned();
    if !input.pull_request.is_empty() {
        let from = origin(&input.pull_request);
        return format!("pull request #{} from {from}", number(&input.pull_request));
    }
    if !input.github_issue.is_empty() {
        let from = origin(&input.github_issue);
        return format!("issue #{} from {from}", number(&input.github_issue));
    }
    if !input.jira.is_empty() {
        return format!("{} from Jira", number(&input.jira));
    }
    if input.repository.is_empty() {
        return input.name.clone();
    }
    let what = if input.branch.is_empty() {
        &input.name
    } else {
        &input.branch
    };
    format!("{what} from {}", origin(&input.repository))
}

/// Who serves `url`: `GitHub`, another host's name, or the directory of a
/// repository on the machine.
fn origin(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    match host {
        "" => last(url),
        "github.com" => "GitHub",
        host => host,
    }
}

fn last(url: &str) -> &str {
    let name = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url);
    name.strip_suffix(".git").unwrap_or(name)
}

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

/// `ev · main @ bdcfcb7`; several sources drop their branches.
fn settled(inputs: &[VolumeInput]) -> String {
    if let [one] = inputs {
        let mut out = one.name.clone();
        if !one.branch.is_empty() {
            let _ = write!(out, " \u{b7} {}", one.branch);
        }
        if !one.commit.is_empty() {
            let _ = write!(out, " @ {}", short(&one.commit));
        }
        return out;
    }
    let mut out = String::new();
    for (at, input) in inputs.iter().take(NAMED).enumerate() {
        if at > 0 {
            out.push_str(", ");
        }
        out.push_str(&input.name);
        if !input.commit.is_empty() {
            let _ = write!(out, " @ {}", short(&input.commit));
        }
    }
    if inputs.len() > NAMED {
        let _ = write!(out, " and {} more", inputs.len() - NAMED);
    }
    out
}

/// What the line opens to once it has settled: where each source came
/// from, the directory, and how long the steps took.
fn detail(setup: &Setup) -> String {
    let Some(end) = setup.end.filter(|_| !setup.failed) else {
        return String::new();
    };
    let mut out = String::new();
    for input in &setup.sources {
        let from = [
            &input.pull_request,
            &input.github_issue,
            &input.jira,
            &input.repository,
            &input.directory,
            &input.volume,
        ];
        let from = from.into_iter().find(|from| !from.is_empty());
        let _ = write!(out, "{}", from.map_or("", |from| from.as_str()));
        if !input.commit.is_empty() {
            let _ = write!(out, " @ {}", input.commit);
        }
        out.push('\n');
    }
    let _ = writeln!(out, "{}", setup.path);
    let ms =
        |from: ev_protocol::Time, to: ev_protocol::Time| duration((to - from).num_milliseconds());
    // a session recorded after its sources, or one whose retry needed only
    // the checkout, has no fetch to time
    let _ = match setup.resolved.filter(|at| *at > setup.start) {
        Some(at) => write!(
            out,
            "Fetched in {}, checked out in {}",
            ms(setup.start, at),
            ms(at, end)
        ),
        None => write!(out, "Checked out in {}", ms(setup.start, end)),
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(spec: &str) -> VolumeInput {
        VolumeInput::parse(spec).unwrap()
    }

    #[test]
    fn a_line_names_what_is_fetched_and_from_where() {
        for (spec, says) in [
            ("ev=git:https://github.com/a/ev#main", "main from GitHub"),
            (
                "ev=git:git@example.com:a/ev.git#x/y",
                "x/y from example.com",
            ),
            ("ev=git:/srv/app.git#main", "main from app"),
            (
                "pr-7=github-pr:https://github.com/a/ev/pull/7",
                "pull request #7 from GitHub",
            ),
            (
                "j=jira:https://a.atlassian.net/browse/AB-1",
                "AB-1 from Jira",
            ),
        ] {
            assert_eq!(fetched(&input(spec)), says, "{spec}");
        }
        let mut default_branch = input("ev=git:https://github.com/a/ev.git#x");
        default_branch.branch.clear();
        assert_eq!(fetched(&default_branch), "ev from GitHub");
    }

    #[test]
    fn a_line_follows_its_sources_from_the_fetch_to_the_checkout() {
        let mut one = input("ev=git:https://github.com/a/ev#main");
        let says = |inputs: &[VolumeInput], state, resolved| headline(inputs, state, resolved);
        let list = std::slice::from_ref(&one);
        assert_eq!(
            says(list, SetupState::Pending, false),
            "Fetching main from GitHub"
        );
        assert_eq!(
            says(list, SetupState::Failed, false),
            "Could not fetch main from GitHub"
        );
        one.commit = "bdcfcb7bd".repeat(5)[..40].into();
        let list = std::slice::from_ref(&one);
        assert_eq!(
            says(list, SetupState::Pending, true),
            "Checking out bdcfcb7"
        );
        assert_eq!(
            says(list, SetupState::Ready, true),
            "ev \u{b7} main @ bdcfcb7"
        );
        let two = [one.clone(), input("b=git:https://github.com/a/b#main")];
        assert_eq!(says(&two, SetupState::Pending, false), "Fetching ev and b");
        assert_eq!(says(&two, SetupState::Ready, true), "ev @ bdcfcb7, b");
    }
}
