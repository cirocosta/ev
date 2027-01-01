use super::{Access, Answer, PullPins, Service, next_page, refusal, transport_error};
use crate::{Result, SessionError};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

const FILES_PER_PAGE: usize = 20;
pub(super) const MAX_FILES_PER_PAGE: usize = 100;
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
        path: Option<&str>,
    ) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let pull_path = format!("/pulls/{number}");
        let pull = self
            .get(&access, &pull_path, &[], "the pull request")
            .await?;
        let pins = PullPins::of(&pull.body)?;
        let files_path = format!("{pull_path}/files");
        let mut page = if path.is_some() { 1 } else { page };
        let per_page = if path.is_some() {
            MAX_FILES_PER_PAGE
        } else {
            FILES_PER_PAGE
        };
        let mut listing_page = page;
        let (next, items) = loop {
            let (next, mut items) = self
                .read_files(&access, &files_path, page, per_page, File::row)
                .await?;
            let Some(path) = path else {
                break (next, items);
            };
            // Report a page of the unfiltered 20-file listing, not the
            // larger upstream page used to look up the path.
            let found = items
                .iter()
                .position(|item| item["path"].as_str() == Some(path));
            let offset = found.unwrap_or_else(|| items.len().saturating_sub(1));
            let listing_pages_per_search_page =
                u32::try_from(MAX_FILES_PER_PAGE / FILES_PER_PAGE).expect("page sizes fit u32");
            let within_page = u32::try_from(offset / FILES_PER_PAGE).expect("file offset fits u32");
            listing_page = (page - 1)
                .saturating_mul(listing_pages_per_search_page)
                .saturating_add(within_page + 1);
            if let Some(index) = found {
                break (None, vec![items.swap_remove(index)]);
            }
            if next.is_none() {
                break (None, Vec::new());
            }
            page = next.expect("another file page");
        };
        let missing = path.filter(|_| items.is_empty());
        // GitHub's list-files endpoint returns at most 3000 files.
        let capped_count = pull.body["changed_files"].as_u64().filter(|&n| n > 3000);
        self.check_pull_pins(
            &access,
            &pull_path,
            pins,
            "the pull request changed while reading files; reload the diff",
        )
        .await?;
        let mut result = json!({
            "repository": access.repository(),
            "number": number,
            "page": listing_page,
            "next": next,
            "head_sha": pins.head,
            "base_sha": pins.base,
            "changed_files": pull.body["changed_files"],
            "additions": pull.body["additions"],
            "deletions": pull.body["deletions"],
            "items": items,
        });
        if let Some(path) = missing {
            result["note"] = json!(if let Some(count) = capped_count {
                format!(
                    "No match for {path:?} in GitHub's first 3000 of {count} changed files. Inspect the pinned checkout with git diff {}...{} -- PATH.",
                    pins.base, pins.head
                )
            } else {
                format!("The pull request does not change {path:?}.")
            });
        }
        Ok(result)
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
