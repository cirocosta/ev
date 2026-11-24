use super::{Service, text};
use crate::{Result, SessionError};
use serde::Deserialize;
use serde_json::{Value, json};

const FILES_PER_PAGE: usize = 20;
const MAX_PATCH_BYTES: usize = 32 << 10;

#[derive(Deserialize)]
struct File {
    filename: String,
    previous_filename: Option<String>,
    status: String,
    additions: u64,
    deletions: u64,
    patch: Option<String>,
}

impl File {
    fn row(&self) -> Value {
        let (patch, state) = match self.patch.as_deref() {
            None | Some("") => (None, "unavailable"),
            Some(patch) if patch.len() > MAX_PATCH_BYTES => (None, "too_large"),
            Some(patch) => (Some(patch), "available"),
        };
        json!({
            "path": self.filename,
            "previous_path": self.previous_filename,
            "status": self.status,
            "additions": self.additions,
            "deletions": self.deletions,
            "patch": patch,
            "patch_state": state,
        })
    }
}

impl Service {
    /// One page of changed files, with the revision pins for inline anchors.
    pub async fn pull_files(
        &self,
        owner: &str,
        name: &str,
        number: u64,
        page: u32,
    ) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let pull_path = format!("/pulls/{number}");
        let pull = self
            .get(&access, &pull_path, &[], "the pull request")
            .await?;
        let (head, base) = pins(&pull.body)?;
        let query = [
            ("per_page", FILES_PER_PAGE.to_string()),
            ("page", page.to_string()),
        ];
        let answer = self
            .get(
                &access,
                &format!("{pull_path}/files"),
                &query,
                "changed files",
            )
            .await?;
        let next = answer.next_page().filter(|next| *next > page);
        let files: Vec<File> = serde_json::from_value(answer.body)
            .map_err(|_| SessionError::unavailable("GitHub returned unreadable changed files"))?;
        if files.len() > FILES_PER_PAGE {
            return Err(SessionError::unavailable(
                "GitHub returned too many changed files in one page",
            ));
        }
        // the files endpoint is live, not pinned. do not label a page with
        // either revision if GitHub reports a move during the read.
        let after = self
            .get(&access, &pull_path, &[], "the pull request")
            .await?;
        if pins(&after.body)? != (head, base) {
            return Err(SessionError::conflict(
                "the pull request changed while reading files; reload the diff",
            ));
        }
        Ok(json!({
            "repository": access.repository(),
            "number": number,
            "page": page,
            "next": next,
            "head_sha": head,
            "base_sha": base,
            "changed_files": pull.body["changed_files"],
            "additions": pull.body["additions"],
            "deletions": pull.body["deletions"],
            "items": files.iter().map(File::row).collect::<Vec<_>>(),
        }))
    }
}

fn pins(pull: &Value) -> Result<(&str, &str)> {
    let head = text(&pull["head"], "sha");
    let base = text(&pull["base"], "sha");
    if head.is_empty() || base.is_empty() {
        return Err(SessionError::unavailable(
            "GitHub did not name the pull request's head and base",
        ));
    }
    Ok((head, base))
}
