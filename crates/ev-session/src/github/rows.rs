//! The parts of GitHub's rows that clients show.
use super::{Access, Kind, text};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The logins and team names whose review is still requested.
pub(super) fn requested_reviewers(pull: &Value) -> Value {
    let names = |list: &str, key: &str| {
        pull[list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(move |row| row[key].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let mut all = names("requested_reviewers", "login");
    all.extend(names("requested_teams", "name"));
    json!(all)
}

/// A row of a list: the same shape for both kinds. A pull request's state
/// is `draft`, `open`, `closed` or `merged`; an issue's `open` or `closed`.
pub(super) fn summary(row: &Value, kind: Kind) -> Value {
    let state = match (kind, text(row, "state")) {
        (Kind::Pull, _)
            if row["merged_at"].is_string()
                || row["pull_request"]["merged_at"].is_string()
                || row["merged"] == true =>
        {
            "merged"
        }
        (Kind::Pull, "open") if row["draft"] == true => "draft",
        (_, "open") => "open",
        _ => "closed",
    };
    json!({
        "id": row["id"],
        "number": row["number"],
        "kind": kind.singular(),
        "title": text(row, "title"),
        "state": state,
        "state_reason": row["state_reason"],
        "author": user(&row["user"]),
        "comments": row["comments"],
        "created_at": row["created_at"],
        "updated_at": row["updated_at"],
        "html_url": row["html_url"],
        "labels": row["labels"].as_array().map(|labels| labels.iter().map(|l| text(l, "name")).collect::<Vec<_>>()).unwrap_or_default(),
    })
}

/// The server's account in a repository GitHub described.
pub(super) fn viewer(access: &Access, repository: &Value) -> Value {
    let permissions = &repository["permissions"];
    let role = ["admin", "maintain", "push", "triage", "pull"]
        .into_iter()
        .find(|role| permissions[*role].as_bool() == Some(true))
        .unwrap_or("none");
    json!({
        "login": access.login,
        "permission": match role { "push" => "write", "pull" => "read", other => other },
        "private": repository["private"].as_bool().unwrap_or(false),
        "default_branch": repository["default_branch"],
    })
}

/// What the server's account may do with an item, from its permission and
/// the item's state. GitHub still decides; a refusal refreshes these.
pub(super) fn actions(viewer: &Value, item: &Value, merged: bool) -> Value {
    let permission = text(viewer, "permission");
    let writer = matches!(permission, "admin" | "maintain" | "write");
    let author = item["author"]["login"] == viewer["login"];
    let locked = item["locked"] == true;
    json!({
        "comment": !locked || writer,
        "edit": writer || author,
        "close": (writer || author) && matches!(text(item, "state"), "open" | "draft"),
        "reopen": (writer || author) && text(item, "state") == "closed" && !merged,
    })
}

pub(super) fn branch(value: &Value) -> Value {
    json!({
        "ref": value["ref"],
        "sha": value["sha"],
        "label": value["label"],
        "repository": value["repo"]["full_name"],
    })
}

pub(crate) fn user(value: &Value) -> Value {
    json!({"login": value["login"], "type": value["type"]})
}

pub(super) fn preview_revision(value: &Value) -> Option<String> {
    value["body"]
        .as_str()
        .filter(|body| body.len() <= 256 << 10)
        .map(|body| format!("{:x}", Sha256::digest(body)))
}

pub(super) fn preview_comment(value: &Value, login: &str) -> Value {
    let mut row = comment(value, login);
    row["preview_revision"] = json!(preview_revision(value));
    row
}

pub(super) fn comment(value: &Value, login: &str) -> Value {
    json!({
        "id": value["id"],
        "author": user(&value["user"]),
        "body": strip_marker(text(value, "body")),
        "created_at": value["created_at"],
        "updated_at": value["updated_at"],
        "html_url": value["html_url"],
        "editable": text(&value["user"], "login") == login,
    })
}

pub(super) fn review(value: &Value) -> Value {
    json!({
        "id": value["id"],
        "author": user(&value["user"]),
        "state": value["state"],
        "body": strip_review_wrapper(text(value, "body")),
        "preview_revision": preview_revision(value),
        "commit_id": value["commit_id"],
        "submitted_at": value["submitted_at"],
        "html_url": value["html_url"],
    })
}

/// The marker that identifies what one write operation created, hidden in
/// rendered Markdown. Clients read bodies without it.
pub(crate) fn marker(id: &str) -> String {
    format!("<!-- ev-operation:{id} -->")
}

pub(super) fn review_wrapper(body: &str) -> Option<(&str, &str)> {
    let (line, summary) = body
        .split_once("\r\n\r\n")
        .filter(|(line, _)| !line.contains('\n'))
        .or_else(|| body.split_once("\n\n"))
        .unwrap_or((body, ""));
    let id = line
        .strip_prefix("<!-- ev-operation:")?
        .strip_suffix(" -->")?;
    (id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some((id, summary))
}

pub(super) fn strip_review_wrapper(body: &str) -> &str {
    review_wrapper(body).map_or(body, |(_, summary)| summary)
}

pub(crate) fn strip_marker(body: &str) -> String {
    let Some(start) = body.rfind("<!-- ev-operation:") else {
        return body.to_owned();
    };
    let rest = &body[start..];
    match rest.find("-->") {
        Some(end) if rest[end + 3..].trim().is_empty() => body[..start].trim_end().to_owned(),
        _ => body.to_owned(),
    }
}
