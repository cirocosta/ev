//! Read-only Jira Cloud access using the server operator's credential.
mod adf;

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ev_protocol::{jira_issue_url, valid_jira_issue_key as valid_key};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub const CAPABILITY: &str = "jira-browse-v1";
const MINE: &str = "assignee = currentUser() AND statusCategory != Done OR assignee = currentUser() AND resolved >= -14d ORDER BY updated DESC";
const FIELDS: &str = "summary,status,issuetype,priority,updated,parent";
const DETAIL_FIELDS: &str =
    "summary,status,issuetype,priority,updated,parent,description,assignee,reporter,labels,created";
const MAX_CONFIG: u64 = 16 << 10;
const MAX_RESPONSE: usize = 2 << 20;
const MAX_CURSOR: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub enum Error {
    Unconfigured,
    Configuration,
    Inaccessible,
    NotFound,
    InvalidKey,
    InvalidUrl,
    WrongOrigin,
    InvalidCursor,
    Busy,
    RateLimited,
    Upstream,
}

type Result<T> = std::result::Result<T, Error>;
type ReadPermit = Arc<OwnedSemaphorePermit>;

async fn blocking<T: Send + 'static>(
    permit: &ReadPermit,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    // cancellation drops the handler, but cannot stop a running job.
    let permit = permit.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|_| Error::Upstream)?
}

pub struct Service {
    path: PathBuf,
    client: OnceLock<Result<Client>>,
    reads: Arc<Semaphore>,
}

struct Settings {
    site: Url,
    email: String,
    token: String,
}

impl Settings {
    fn read(path: &Path) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct File {
            site: String,
            email: String,
            token: String,
        }
        let file =
            ev_store::fs::open_file(path, ev_store::fs::OpenMode::ReadOnly).map_err(|error| {
                match error {
                    ev_store::Error::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        Error::Unconfigured
                    }
                    _ => Error::Configuration,
                }
            })?;
        if file
            .metadata()
            .map_err(|_| Error::Configuration)?
            .permissions()
            .mode()
            & 0o777
            != 0o600
        {
            return Err(Error::Configuration);
        }
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Configuration)?;
        if bytes.len() as u64 > MAX_CONFIG {
            return Err(Error::Configuration);
        }
        let File { site, email, token } =
            serde_json::from_slice(&bytes).map_err(|_| Error::Configuration)?;
        let site = Url::parse(&site).map_err(|_| Error::Configuration)?;
        let loopback = site.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        });
        let visible = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic());
        if !(site.scheme() == "https" || site.scheme() == "http" && loopback)
            || !site.has_host()
            || !site.username().is_empty()
            || site.password().is_some()
            || site.path() != "/"
            || site.query().is_some()
            || site.fragment().is_some()
            || !visible(&email)
            || email.contains(':')
            || !visible(&token)
        {
            return Err(Error::Configuration);
        }
        Ok(Self { site, email, token })
    }
}

impl Service {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            path: config_dir.join("jira.json"),
            client: OnceLock::new(),
            reads: Arc::new(Semaphore::new(8)),
        }
    }

    /// Local configuration only: no network probe or credential disclosure.
    pub fn configured(&self) -> bool {
        Settings::read(&self.path).is_ok()
    }

    fn admit(&self) -> Result<ReadPermit> {
        self.reads
            .clone()
            .try_acquire_owned()
            .map(Arc::new)
            .map_err(|_| Error::Busy)
    }

    async fn settings(&self, permit: &ReadPermit) -> Result<Settings> {
        let path = self.path.clone();
        blocking(permit, move || Settings::read(&path)).await
    }

    pub async fn mine(&self, cursor: &str) -> Result<Value> {
        let permit = self.admit()?;
        let settings = self.settings(&permit).await?;
        if !cursor.is_empty() && (!valid_cursor(cursor) || cursor.contains(&settings.token)) {
            return Err(Error::InvalidCursor);
        }
        let cursor = (!cursor.is_empty()).then_some(cursor);
        let (items, next_cursor) = self.search(&permit, &settings, MINE, 50, cursor).await?;
        blocking(&permit, move || {
            public(json!({"items":items,"next_cursor":next_cursor}), &settings)
        })
        .await
    }

    pub async fn issue(&self, key: &str) -> Result<Value> {
        let permit = self.admit()?;
        let settings = self.settings(&permit).await?;
        if !valid_key(key) || key.contains(&settings.token) {
            return Err(Error::InvalidKey);
        }
        let issue: Issue<DetailFields> = self
            .get(
                &permit,
                &settings,
                &format!("/rest/api/3/issue/{key}"),
                &[("fields", DETAIL_FIELDS), ("updateHistory", "false")],
            )
            .await?;
        let fields = issue.fields;
        let item = Item::new(issue.key, fields.item, &settings)?;
        let (description, settings) = blocking(&permit, move || {
            let description = fields
                .description
                .map(|description| {
                    reject_secret(&description, &settings)?;
                    adf::markdown(&description)
                })
                .transpose()?;
            Ok((description, settings))
        })
        .await?;
        let (children, children_next) = self
            .search(
                &permit,
                &settings,
                &format!("parent = {}", item.key),
                100,
                None,
            )
            .await?;
        blocking(&permit, move || {
            public(
                serde_json::to_value(Detail {
                    item,
                    description,
                    assignee: fields.assignee,
                    reporter: fields.reporter,
                    labels: fields.labels,
                    created: fields.created,
                    children,
                    children_truncated: children_next.is_some(),
                })
                .map_err(|_| Error::Upstream)?,
                &settings,
            )
        })
        .await
    }

    /// Capture the selected issue and its references without following them.
    pub(crate) async fn capture(&self, raw: &str) -> Result<(String, Vec<u8>)> {
        let (url, key) = jira_issue_url(raw).ok_or(Error::InvalidUrl)?;
        let permit = self.admit()?;
        let settings = self.settings(&permit).await?;
        if url.origin() != settings.site.origin() {
            return Err(Error::WrongOrigin);
        }
        if raw.contains(&settings.token) || url.as_str().contains(&settings.token) {
            return Err(Error::InvalidUrl);
        }
        let issue: Issue<CaptureFields> = self
            .get(
                &permit,
                &settings,
                &format!("/rest/api/3/issue/{key}"),
                &[
                    (
                        "fields",
                        "summary,description,labels,status,issuetype,issuelinks,attachment,subtasks",
                    ),
                    ("updateHistory", "false"),
                ],
            )
            .await?;
        let key = key.to_owned();
        let url = url.to_string();
        blocking(&permit, move || {
            if !valid_key(&issue.key) || !issue.key.eq_ignore_ascii_case(&key) {
                return Err(Error::Upstream);
            }
            let mut fields = issue.fields;
            fields.labels.sort_unstable();
            let description = fields
                .description
                .map(|description| {
                    reject_secret(&description, &settings)?;
                    adf::markdown(&description)
                })
                .transpose()?;
            let body = Capture {
                url: &url,
                key: issue.key,
                summary: fields.summary,
                description,
                labels: fields.labels,
                status: fields.status.name,
                issue_type: fields.issuetype.name,
                linked_issues: fields
                    .issuelinks
                    .into_iter()
                    .map(IssueLink::reference)
                    .collect::<Result<_>>()?,
                attachments: fields.attachment,
                subtasks: fields
                    .subtasks
                    .into_iter()
                    .map(IssueReference::checked_key)
                    .collect::<Result<_>>()?,
            };
            reject_secret(
                &serde_json::to_value(&body).map_err(|_| Error::Upstream)?,
                &settings,
            )?;
            let mut bytes = serde_json::to_vec_pretty(&body).map_err(|_| Error::Upstream)?;
            bytes.push(b'\n');
            Ok((url, bytes))
        })
        .await
    }

    async fn search(
        &self,
        permit: &ReadPermit,
        settings: &Settings,
        jql: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<(Vec<Item>, Option<String>)> {
        let max = limit.to_string();
        let mut query = vec![("jql", jql), ("maxResults", &max), ("fields", FIELDS)];
        if let Some(cursor) = cursor {
            query.push(("nextPageToken", cursor));
        }
        let page: Search = self
            .get(permit, settings, "/rest/api/3/search/jql", &query)
            .await?;
        let next = match (page.is_last, page.next_page_token) {
            (Some(true) | None, None) => None,
            (Some(false) | None, Some(next))
                if valid_cursor(&next) && Some(next.as_str()) != cursor =>
            {
                Some(next)
            }
            _ => return Err(Error::Upstream),
        };
        let items = page
            .issues
            .into_iter()
            .take(limit)
            .map(|issue| Item::new(issue.key, issue.fields, settings))
            .collect::<Result<_>>()?;
        Ok((items, next))
    }

    async fn get<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        permit: &ReadPermit,
        settings: &Settings,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let client = self
            .client
            .get_or_init(|| {
                Client::builder()
                    .timeout(Duration::from_secs(15))
                    .connect_timeout(Duration::from_secs(5))
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|_| Error::Upstream)
            })
            .as_ref()
            .map_err(|e| *e)?;
        let url = settings.site.join(path).map_err(|_| Error::Upstream)?;
        // reqwest marks the Basic header sensitive; never format the request,
        // response body, or upstream error for the caller or server log.
        let mut response = client
            .get(url)
            .query(query)
            .header("accept", "application/json")
            .basic_auth(&settings.email, Some(&settings.token))
            .send()
            .await
            .map_err(|_| Error::Upstream)?;
        match response.status() {
            StatusCode::OK => (),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Error::Inaccessible),
            StatusCode::NOT_FOUND if path != "/rest/api/3/search/jql" => {
                return Err(Error::NotFound);
            }
            StatusCode::TOO_MANY_REQUESTS => return Err(Error::RateLimited),
            _ => return Err(Error::Upstream),
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_RESPONSE as u64)
        {
            return Err(Error::Upstream);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Upstream)? {
            if chunk.len() > MAX_RESPONSE - bytes.len() {
                return Err(Error::Upstream);
            }
            bytes.extend_from_slice(&chunk);
        }
        blocking(permit, move || {
            serde_json::from_slice(&bytes).map_err(|_| Error::Upstream)
        })
        .await
    }
}

fn valid_cursor(cursor: &str) -> bool {
    !cursor.is_empty() && cursor.len() <= MAX_CURSOR && !cursor.chars().any(char::is_control)
}

// Don't send an upstream value that reflects the credential, even through a
// projected field or cursor. The public object's keys are all static.
fn public(body: Value, settings: &Settings) -> Result<Value> {
    reject_secret(&body, settings)?;
    Ok(body)
}

fn reject_secret(body: &Value, settings: &Settings) -> Result<()> {
    fn contains(value: &Value, token: &str) -> bool {
        match value {
            Value::String(text) => text.contains(token),
            Value::Array(items) => items.iter().any(|item| contains(item, token)),
            Value::Object(fields) => fields.values().any(|value| contains(value, token)),
            _ => false,
        }
    }
    if contains(body, &settings.token) {
        Err(Error::Upstream)
    } else {
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    issues: Vec<Issue<ItemFields>>,
    is_last: Option<bool>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct Issue<T> {
    key: String,
    fields: T,
}

#[derive(Deserialize)]
struct ItemFields {
    summary: String,
    status: JiraStatus,
    issuetype: IssueType,
    priority: Option<Name>,
    updated: String,
    parent: Option<Issue<ParentFields>>,
}

#[derive(Deserialize)]
struct ParentFields {
    summary: String,
    issuetype: IssueType,
}

#[derive(Serialize)]
struct Capture<'a> {
    url: &'a str,
    key: String,
    summary: String,
    description: Option<String>,
    labels: Vec<String>,
    status: String,
    #[serde(rename = "type")]
    issue_type: String,
    linked_issues: Vec<LinkedIssue>,
    attachments: Vec<Attachment>,
    subtasks: Vec<String>,
}

#[derive(Deserialize)]
struct CaptureFields {
    summary: String,
    description: Option<Value>,
    labels: Vec<String>,
    status: Name,
    issuetype: Name,
    #[serde(default)]
    issuelinks: Vec<IssueLink>,
    #[serde(default)]
    attachment: Vec<Attachment>,
    #[serde(default)]
    subtasks: Vec<IssueReference>,
}

#[derive(Deserialize)]
struct IssueReference {
    key: String,
}

impl IssueReference {
    fn checked_key(self) -> Result<String> {
        valid_key(&self.key)
            .then_some(self.key)
            .ok_or(Error::Upstream)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueLink {
    #[serde(rename = "type")]
    kind: LinkType,
    inward_issue: Option<IssueReference>,
    outward_issue: Option<IssueReference>,
}

#[derive(Deserialize)]
struct LinkType {
    inward: String,
    outward: String,
}

impl IssueLink {
    fn reference(self) -> Result<LinkedIssue> {
        let (issue, relationship) = match (self.inward_issue, self.outward_issue) {
            (Some(issue), None) => (issue, self.kind.inward),
            (None, Some(issue)) => (issue, self.kind.outward),
            _ => return Err(Error::Upstream),
        };
        Ok(LinkedIssue {
            key: issue.checked_key()?,
            relationship,
        })
    }
}

#[derive(Serialize)]
struct LinkedIssue {
    key: String,
    relationship: String,
}

#[derive(Deserialize, Serialize)]
struct Attachment {
    id: String,
    filename: String,
    size: u64,
    #[serde(rename(deserialize = "mimeType"))]
    mime_type: String,
}

#[derive(Deserialize)]
struct DetailFields {
    #[serde(flatten)]
    item: ItemFields,
    description: Option<Value>,
    assignee: Option<Person>,
    reporter: Option<Person>,
    labels: Vec<String>,
    created: String,
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JiraStatus {
    name: String,
    status_category: StatusCategory,
}

#[derive(Deserialize)]
struct StatusCategory {
    key: Category,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Category {
    New,
    Indeterminate,
    Done,
}

#[derive(Deserialize, Serialize)]
struct IssueType {
    name: String,
    subtask: bool,
    #[serde(rename(deserialize = "hierarchyLevel"))]
    hierarchy_level: i32,
}

#[derive(Deserialize, Serialize)]
struct Person {
    #[serde(rename(deserialize = "accountId"))]
    account_id: String,
    #[serde(rename(deserialize = "displayName"))]
    display_name: String,
}

#[derive(Serialize)]
struct Status {
    name: String,
    category: Category,
}

#[derive(Serialize)]
struct Parent {
    key: String,
    summary: String,
    #[serde(rename = "type")]
    kind: IssueType,
}

#[derive(Serialize)]
struct Item {
    key: String,
    summary: String,
    status: Status,
    #[serde(rename = "type")]
    kind: IssueType,
    priority: Option<String>,
    updated: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<Parent>,
    url: String,
}

impl Item {
    fn new(key: String, fields: ItemFields, settings: &Settings) -> Result<Self> {
        if !valid_key(&key) || key.contains(&settings.token) {
            return Err(Error::Upstream);
        }
        let url = settings
            .site
            .join(&format!("/browse/{key}"))
            .map_err(|_| Error::Upstream)?
            .into();
        let parent = fields.parent.map(|parent| Parent {
            key: parent.key,
            summary: parent.fields.summary,
            kind: parent.fields.issuetype,
        });
        Ok(Self {
            key,
            url,
            parent,
            summary: fields.summary,
            kind: fields.issuetype,
            status: Status {
                name: fields.status.name,
                category: fields.status.status_category.key,
            },
            priority: fields.priority.map(|priority| priority.name),
            updated: fields.updated,
        })
    }
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    item: Item,
    description: Option<String>,
    assignee: Option<Person>,
    reporter: Option<Person>,
    labels: Vec<String>,
    created: String,
    children: Vec<Item>,
    children_truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[test]
    fn cancelled_read_keeps_its_slot_until_blocking_work_ends() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let slots = Arc::new(Semaphore::new(1));
            let permit = Arc::new(slots.clone().try_acquire_owned().unwrap());
            let (started, start) = oneshot::channel();
            let (release, released) = oneshot::channel();
            let task = tokio::spawn(async move {
                blocking(&permit, move || {
                    started.send(()).unwrap();
                    let _ = released.blocking_recv();
                    Ok(())
                })
                .await
            });
            start.await.unwrap();
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            assert_eq!(slots.available_permits(), 0);
            release.send(()).unwrap();
            let _permit = tokio::time::timeout(Duration::from_secs(2), slots.acquire())
                .await
                .unwrap()
                .unwrap();
        });
    }
}
