use super::{Access, Answer, Service, next_page, pull_pins, refusal, transport_error};
use crate::{Result, SessionError};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

const FILES_PER_PAGE: usize = 20;
const MAX_PATCH_BYTES: usize = 32 << 10;

#[derive(Deserialize)]
pub(super) struct File {
    pub(super) filename: String,
    previous_filename: Option<String>,
    status: String,
    additions: u64,
    deletions: u64,
    pub(super) patch: Option<String>,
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
        let (head, base) = pull_pins(&pull.body)?;
        let (next, items) = self
            .read_files(
                &access,
                &format!("{pull_path}/files"),
                page,
                FILES_PER_PAGE,
                File::row,
            )
            .await?;
        self.check_pull_pins(
            &access,
            &pull_path,
            (head, base),
            "the pull request changed while reading files; reload the diff",
        )
        .await?;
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
            "items": items,
        }))
    }

    /// One page of changed files, each as `project` keeps it.
    pub(super) async fn read_files<T: Send + 'static>(
        &self,
        access: &Access,
        path: &str,
        page: u32,
        per_page: usize,
        project: fn(&File) -> T,
    ) -> Result<(Option<u32>, Vec<T>)> {
        let query = [
            ("per_page", per_page.to_string()),
            ("page", page.to_string()),
        ];
        // acquire before receiving the body so waiters do not buffer large
        // pages. the worker keeps its slot even if the caller disconnects.
        let slot = self
            .file_reads
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| SessionError::unavailable("GitHub file reads are unavailable"))?;
        let (status, headers, bytes) = self
            .request_bytes(
                &access.settings,
                Method::GET,
                &access.repo_path(path),
                &query,
                None,
            )
            .await
            .map_err(transport_error)?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            if !status.is_success() {
                let answer = Answer {
                    status,
                    headers,
                    body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                };
                return Err(refusal(&answer, "changed files"));
            }
            let next = next_page(&headers).filter(|next| *next > page);
            let files: Vec<File> = serde_json::from_slice(&bytes).map_err(|_| {
                SessionError::unavailable("GitHub returned unreadable changed files")
            })?;
            if files.len() > per_page {
                return Err(SessionError::unavailable(
                    "GitHub returned too many changed files in one page",
                ));
            }
            Ok((next, files.iter().map(project).collect()))
        })
        .await
        .map_err(|_| SessionError::unavailable("GitHub's changed files could not be decoded"))?
    }
}
