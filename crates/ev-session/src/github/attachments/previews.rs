use super::super::{Access, Service, read_bounded};
use crate::{Result, SessionError};
use base64::Engine as _;
use pulldown_cmark::{Event, Parser, Tag};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

type AssetKey = (String, String);
type Flight = tokio::sync::Mutex<()>;

const PREFIX: &str = "https://github.com/user-attachments/assets/";
const LIMIT: usize = 8 << 20;
const BATCH_TIME: Duration = Duration::from_secs(4);
const TILE_TIME: Duration = Duration::from_secs(7);

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Description,
    Comment,
    Review,
    Inline,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    pull: bool,
    number: u64,
    source: Source,
    source_id: Option<u64>,
    assets: Vec<String>,
    proof: Option<PreviewProof>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewProof {
    revision: String,
    generation: String,
}

struct ImageSource<'a> {
    path: &'a str,
    item: &'a str,
    api_repo: &'a str,
    number: u64,
    pull: bool,
    id: Option<u64>,
}

#[derive(Default)]
pub(in crate::github) struct PreviewCache {
    state: Mutex<CacheState>,
}

#[derive(Default)]
struct CacheState {
    entries: std::collections::VecDeque<(AssetKey, Instant, bytes::Bytes)>,
    flights: std::collections::HashMap<AssetKey, Weak<Flight>>,
}

fn locate_source(
    pull: bool,
    number: u64,
    source: &Source,
    source_id: Option<u64>,
    assets: &[String],
) -> Result<(String, String, Option<u64>)> {
    let bad = || SessionError::invalid("invalid image preview batch");
    if number == 0
        || assets.is_empty()
        || assets.len() > 4
        || assets.iter().any(|id| !asset_id(id))
        || assets
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != assets.len()
    {
        return Err(bad());
    }
    let item = if pull {
        format!("/pulls/{number}")
    } else {
        format!("/issues/{number}")
    };
    let id = source_id.filter(|id| *id > 0);
    let path = match (source, id, pull) {
        (Source::Description, None, _) if source_id.is_none() => item.clone(),
        (Source::Comment, Some(id), _) => format!("/issues/comments/{id}"),
        (Source::Review, Some(id), true) => format!("{item}/reviews/{id}"),
        (Source::Inline, Some(id), true) => format!("/pulls/comments/{id}"),
        _ => return Err(bad()),
    };
    Ok((path, item, id))
}

fn asset_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn references(body: &str) -> impl Iterator<Item = &str> {
    // Borrow the destination when possible; use an owned value for reference links.
    #[derive(PartialEq)]
    enum HtmlBlock {
        Start,
        Details,
        Images,
        Other,
    }
    let mut block = HtmlBlock::Other;
    Parser::new(body).filter_map(move |event| match event {
        Event::Start(Tag::HtmlBlock) => {
            block = HtmlBlock::Start;
            None
        }
        Event::Start(Tag::Image {
            dest_url: pulldown_cmark::CowStr::Borrowed(url),
            ..
        }) => url.strip_prefix(PREFIX).filter(|id| asset_id(id)),
        Event::Html(pulldown_cmark::CowStr::Borrowed(tag)) => {
            // HTML blocks emit one event per line, including inside comments.
            let line = tag.trim_end_matches(['\r', '\n', ' ', '\t']);
            let content = line.trim_start_matches(' ');
            let own_line = line.len() - content.len() <= 3;
            let asset = if own_line && matches!(block, HtmlBlock::Start | HtmlBlock::Images) {
                html_asset(content)
            } else {
                None
            };
            block = if asset.is_some() {
                HtmlBlock::Images
            } else if own_line
                && block == HtmlBlock::Start
                && matches!(content, "<details>" | "<details open>")
            {
                HtmlBlock::Details
            } else if own_line
                && block == HtmlBlock::Details
                && content
                    .strip_prefix("<summary>")
                    .and_then(|summary| summary.strip_suffix("</summary>"))
                    .is_some_and(|summary| !summary.contains(['<', '>']))
            {
                HtmlBlock::Images
            } else {
                HtmlBlock::Other
            };
            asset
        }
        Event::InlineHtml(pulldown_cmark::CowStr::Borrowed(tag)) => html_asset(tag),
        _ => None,
    })
}

fn recheck_retryable(status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap) -> bool {
    status.is_server_error()
        || status.as_u16() == 429
        || (status.as_u16() == 403
            && (headers.contains_key(reqwest::header::RETRY_AFTER)
                || headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|value| value == "0")))
}

fn html_asset(tag: &str) -> Option<&str> {
    let tag = tag.trim_matches([' ', '\t', '\r', '\n']);
    if tag.len() > 1024 {
        return None;
    }
    let mut rest = tag.strip_prefix("<img")?;
    let mut seen = 0;
    let mut asset = None;
    loop {
        let trimmed = rest.trim_start_matches([' ', '\t']);
        if matches!(trimmed, ">" | "/>") {
            return asset;
        }
        if trimmed.len() == rest.len() {
            return None;
        }
        let (key, value) = trimmed.split_once("=\"")?;
        let (value, tail) = value.split_once('"')?;
        if value.contains(['<', '>', '\r', '\n']) {
            return None;
        }
        let bit = match key {
            "src" => {
                asset = Some(value.strip_prefix(PREFIX).filter(|id| asset_id(id))?);
                1
            }
            "alt" => 2,
            "width" | "height"
                if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) =>
            {
                if key == "width" { 4 } else { 8 }
            }
            _ => return None,
        };
        if seen & bit != 0 {
            return None;
        }
        seen |= bit;
        rest = tail;
    }
}

fn asset_redirect(raw: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(raw).ok()?;
    let (repo, file) = url.path().strip_prefix('/')?.split_once('/')?;
    (raw.starts_with("https://github-production-user-asset-6210df.s3.amazonaws.com/")
        && url.fragment().is_none()
        && !repo.is_empty()
        && repo.bytes().all(|b| b.is_ascii_digit())
        && !file.is_empty()
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    .then_some(url)
}

impl Service {
    pub async fn image_previews(
        &self,
        owner: &str,
        name: &str,
        request: PreviewRequest,
    ) -> Result<Value> {
        tokio::time::timeout(
            Duration::from_secs(if request.assets.len() == 1 { 11 } else { 8 }),
            self.image_preview_batch(owner, name, request),
        )
        .await
        .map_err(|_| SessionError::unavailable("image preview batch timed out"))?
    }

    async fn image_preview_batch(
        &self,
        owner: &str,
        name: &str,
        request: PreviewRequest,
    ) -> Result<Value> {
        let PreviewRequest {
            pull,
            number,
            source,
            source_id,
            assets,
            proof,
        } = request;
        let (path, item, id) = locate_source(pull, number, &source, source_id, &assets)?;
        let access = self.attachment_access(owner, name).await?;
        let repo = self.get(&access, "", &[], "the repository").await?.body;
        if repo["private"].as_bool() != Some(false) || repo["visibility"] != "public" {
            return Ok(json!({"images": []}));
        }
        let repo_id = repo["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(|| SessionError::invalid("invalid image preview batch"))?;
        let settings = access.settings.clone();
        let answer = self.get(&access, &path, &[], "the image source").await?;
        let etag = answer.headers.get(reqwest::header::ETAG).cloned();
        let source = answer.body;
        let api_repo = format!("https://api.github.com{}", access.repo_path(""));
        let target = ImageSource {
            path: &path,
            item: &item,
            api_repo: &api_repo,
            number,
            pull,
            id,
        };
        if !self.valid_image_source(&access, &source, &target).await? {
            return Ok(json!({"images": []}));
        }
        let body = source["body"]
            .as_str()
            .filter(|body| body.len() <= 256 << 10)
            .unwrap_or_default();
        let revision = super::super::preview_revision(&source);
        let generation = self.preview_generation(&access);
        if let Some(proof) = proof.as_ref()
            && (revision.as_deref() != Some(proof.revision.as_str())
                || generation != proof.generation)
        {
            return Err(SessionError::conflict(
                "image preview source or viewer changed",
            ));
        }
        // Local cache keys stay on the owner; do not disclose a credential digest.
        let scope = format!(
            "{repo_id}:{}:{}:{:x}",
            access.login,
            access.credential,
            sha2::digest::generic_array::GenericArray::from(settings.generation)
        );
        let images = self
            .preview_cache
            .collect_images(&scope, body, assets, |id| async move {
                self.public_image(&id).await
            })
            .await;
        // Without a validator, proof describes the admission snapshot. With one,
        // recheck the exact source before returning bytes from a potentially held fill.
        if proof.is_some()
            && images.iter().any(|image| image.get("data").is_some())
            && let Some(etag) = etag
        {
            let recheck = self.recheck_image_source(
                &access,
                &target,
                etag,
                revision.as_deref(),
                source["id"].as_u64(),
            );
            tokio::time::timeout(Duration::from_secs(2), recheck)
                .await
                .map_err(|_| SessionError::unavailable("image source recheck timed out"))??;
        }
        let mut current = self.settings()?;
        if current.token.is_empty() {
            current.token = self.gh_token(proof.is_some()).await?;
        }
        if current.generation != settings.generation
            || super::super::credential(&current) != access.credential
            || self.settings()?.generation != settings.generation
        {
            return Err(SessionError::unavailable("repository settings changed"));
        }
        Ok(
            json!({"revision": revision, "viewer_login": access.login, "generation": generation, "images": images}),
        )
    }

    async fn valid_image_source(
        &self,
        access: &Access,
        source: &Value,
        target: &ImageSource<'_>,
    ) -> Result<bool> {
        let ImageSource {
            path,
            item,
            api_repo,
            number,
            pull,
            id,
        } = *target;
        let is_parent = if path == item {
            source["number"].as_u64() == Some(number)
                && (pull || source.get("pull_request").is_none())
        } else if path.starts_with("/issues/comments/") {
            source["issue_url"]
                .as_str()
                .is_some_and(|url| url.eq_ignore_ascii_case(&format!("{api_repo}/issues/{number}")))
                && (pull
                    || self
                        .get(access, item, &[], "the issue")
                        .await?
                        .body
                        .get("pull_request")
                        .is_none())
                && (!pull
                    || self.get(access, item, &[], "the pull request").await?.body["number"]
                        .as_u64()
                        == Some(number))
        } else {
            source["pull_request_url"]
                .as_str()
                .is_some_and(|url| url.eq_ignore_ascii_case(&format!("{api_repo}{item}")))
        };
        Ok::<_, SessionError>(is_parent && id.is_none_or(|id| source["id"].as_u64() == Some(id)))
    }

    async fn recheck_image_source(
        &self,
        access: &Access,
        target: &ImageSource<'_>,
        etag: reqwest::header::HeaderValue,
        revision: Option<&str>,
        source_id: Option<u64>,
    ) -> Result<()> {
        let request = self
            .github_request(
                &access.settings,
                reqwest::Method::GET,
                &access.repo_path(target.path),
                &[],
            )
            .header(reqwest::header::IF_NONE_MATCH, etag);
        let response = super::super::send_read(request)
            .await
            .map_err(|_| SessionError::unavailable("image source recheck failed"))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(());
        }
        if recheck_retryable(status, response.headers()) {
            return Err(SessionError::unavailable(
                "image source recheck temporarily unavailable",
            ));
        }
        let changed =
            || SessionError::conflict("image preview source changed or could not be verified");
        if status != reqwest::StatusCode::OK {
            return Err(changed());
        }
        let bytes = read_bounded(response, 512 << 10)
            .await
            .map_err(|_| SessionError::unavailable("image source recheck body unavailable"))?;
        let current: Value = serde_json::from_slice(&bytes).map_err(|_| changed())?;
        if super::super::preview_revision(&current).as_deref() != revision
            || current["id"].as_u64() != source_id
            || !self.valid_image_source(access, &current, target).await?
        {
            return Err(changed());
        }
        Ok(())
    }
}

impl PreviewCache {
    async fn collect_images<F, Fut>(
        &self,
        scope: &str,
        body: &str,
        assets: Vec<String>,
        fetch: F,
    ) -> Vec<Value>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = std::result::Result<bytes::Bytes, Option<u64>>>,
    {
        let allowed: std::collections::HashSet<_> = references(body).collect();
        let deadline = tokio::time::Instant::now()
            + if assets.len() == 1 {
                TILE_TIME
            } else {
                BATCH_TIME
            };
        let fetch = &fetch;
        let results = futures_util::future::join_all(
            assets
                .into_iter()
                .filter(|id| allowed.contains(id.as_str()))
                .map(|id| async move {
                    let key = (scope.to_owned(), id.clone());
                    let outcome = tokio::time::timeout_at(
                        deadline,
                        self.image(key, async || fetch(id.clone()).await),
                    )
                    .await
                    .unwrap_or(Err(Some(0)));
                    (id, outcome)
                }),
        )
        .await;
        let mut images = Vec::new();
        let mut remaining = 2 * LIMIT;
        for (id, outcome) in results {
            match outcome {
                Ok(bytes) if bytes.len() <= remaining => {
                    remaining -= bytes.len();
                    images.push(json!({"id": id, "data": base64::engine::general_purpose::STANDARD.encode(bytes)}));
                }
                Err(Some(after)) => images.push(json!({"id": id, "retry_after": after})),
                _ => {}
            }
        }
        images
    }

    fn cached(state: &mut CacheState, key: &AssetKey) -> Option<bytes::Bytes> {
        state
            .entries
            .retain(|entry| entry.1.elapsed() < Duration::from_secs(60));
        state
            .entries
            .iter()
            .find(|entry| &entry.0 == key)
            .map(|entry| entry.2.clone())
    }

    async fn image(
        &self,
        key: AssetKey,
        fetch: impl AsyncFnOnce() -> std::result::Result<bytes::Bytes, Option<u64>>,
    ) -> std::result::Result<bytes::Bytes, Option<u64>> {
        let flight = {
            let mut state = crate::lock(&self.state);
            if let Some(bytes) = Self::cached(&mut state, &key) {
                return Ok(bytes);
            }
            state.flights.retain(|_, flight| flight.strong_count() > 0);
            if let Some(flight) = state.flights.get(&key).and_then(Weak::upgrade) {
                flight
            } else {
                if state.flights.len() >= 4 {
                    return Err(Some(0));
                }
                let flight = Arc::new(Flight::default());
                state.flights.insert(key.clone(), Arc::downgrade(&flight));
                flight
            }
        };
        let _fill = tokio::time::timeout(Duration::from_secs(12), flight.lock())
            .await
            .map_err(|_| Some(0))?;
        if let Some(bytes) = Self::cached(&mut crate::lock(&self.state), &key) {
            return Ok(bytes);
        }
        let bytes = fetch().await?;
        let mut state = crate::lock(&self.state);
        if state.entries.len() == 4 {
            state.entries.pop_front();
        }
        state
            .entries
            .push_back((key, Instant::now(), bytes.clone()));
        Ok(bytes)
    }
}

impl Service {
    async fn public_image(&self, id: &str) -> std::result::Result<bytes::Bytes, Option<u64>> {
        tokio::time::timeout(Duration::from_secs(12), self.fetch_public_image(id))
            .await
            .map_err(|_| Some(0))?
    }

    async fn fetch_public_image(&self, id: &str) -> std::result::Result<bytes::Bytes, Option<u64>> {
        let mut response = self
            .downloads
            .get(format!("{PREFIX}{id}"))
            .header("accept-encoding", "identity")
            .send()
            .await
            .map_err(|_| Some(0))?;
        if response.status() == reqwest::StatusCode::FOUND {
            let target = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .and_then(asset_redirect)
                .ok_or(None)?;
            response = self
                .downloads
                .get(target)
                .header("accept-encoding", "identity")
                .send()
                .await
                .map_err(|_| Some(0))?;
        }
        let status = response.status();
        if status.is_server_error() || status.as_u16() == 429 {
            let after = response.headers().get("retry-after").map_or(0, |value| {
                value
                    .to_str()
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(u64::MAX)
            });
            return Err(Some(after));
        }
        if status != reqwest::StatusCode::OK
            || response.headers().contains_key("content-encoding")
            || response
                .content_length()
                .is_some_and(|size| size > LIMIT as u64)
        {
            return Err(None);
        }
        let bytes = read_bounded(response, LIMIT).await.map_err(|_| None)?;
        let description = crate::blobs::describe(&bytes).map_err(|_| None)?;
        if !matches!(
            description["mime"].as_str(),
            Some("image/png" | "image/jpeg")
        ) || description["width"].as_u64().unwrap_or_default()
            * description["height"].as_u64().unwrap_or_default()
            > 24_000_000
        {
            return Err(None);
        }
        Ok(bytes.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_revisit_and_edit_recheck_references_before_fetching() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let cache = PreviewCache::default();
                let seen = std::cell::RefCell::new(Vec::new());
                let fetch = |id: String| {
                    seen.borrow_mut().push(id);
                    std::future::ready(Ok(bytes::Bytes::from_static(b"fixture")))
                };
                let original = format!("![a]({PREFIX}A) ![a]({PREFIX}A) ![b]({PREFIX}B)");
                let edited = format!("![b]({PREFIX}B) ![c]({PREFIX}C)");
                let results = cache
                    .collect_images("scope", &original, vec!["A".into(), "B".into()], fetch)
                    .await;
                assert_eq!(results.len(), 2);
                assert_eq!(seen.take(), ["A", "B"]);
                let results = cache
                    .collect_images("scope", &original, vec!["A".into(), "B".into()], fetch)
                    .await;
                assert_eq!(results.len(), 2);
                assert_eq!(seen.take(), [] as [String; 0]);
                let results = cache
                    .collect_images(
                        "scope",
                        &edited,
                        vec!["A".into(), "B".into(), "C".into()],
                        fetch,
                    )
                    .await;
                assert_eq!(
                    results
                        .iter()
                        .map(|entry| entry["id"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                    ["B", "C"]
                );
                assert_eq!(seen.take(), ["C"]);
            });
    }

    #[test]
    fn warm_source_finishes_while_unrelated_source_is_held() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let cache = PreviewCache::default();
                let warm = format!("![warm]({PREFIX}A)");
                let held = format!("![held]({PREFIX}B)");
                cache
                    .collect_images("scope", &warm, vec!["A".into()], |_| async {
                        Ok(bytes::Bytes::from_static(b"warm"))
                    })
                    .await;
                let entered = tokio::sync::Notify::new();
                let release = tokio::sync::Notify::new();
                let fill = cache.collect_images("scope", &held, vec!["B".into()], |_| async {
                    entered.notify_one();
                    release.notified().await;
                    Ok(bytes::Bytes::from_static(b"held"))
                });
                let hit = async {
                    entered.notified().await;
                    let result = tokio::time::timeout(
                        Duration::from_secs(1),
                        cache.collect_images("scope", &warm, vec!["A".into()], |_| async {
                            panic!("unexpected cache miss")
                        }),
                    )
                    .await
                    .expect("unrelated fill blocked the warm hit");
                    assert_eq!(result.len(), 1);
                    release.notify_one();
                };
                tokio::join!(fill, hit);
            });
    }

    #[test]
    fn same_batch_keeps_warm_and_ready_assets_when_first_fill_is_held() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let cache = PreviewCache::default();
                let body = format!("![held]({PREFIX}B) ![warm]({PREFIX}A) ![ready]({PREFIX}C)");
                cache
                    .collect_images("scope", &body, vec!["A".into()], |_| async {
                        Ok(bytes::Bytes::from_static(b"warm"))
                    })
                    .await;
                let images = tokio::time::timeout(
                    BATCH_TIME + Duration::from_secs(1),
                    cache.collect_images(
                        "scope",
                        &body,
                        vec!["B".into(), "A".into(), "C".into()],
                        |id| async move {
                            match id.as_str() {
                                "B" => std::future::pending().await,
                                "C" => Ok(bytes::Bytes::from_static(b"ready")),
                                _ => panic!("warm asset should not download"),
                            }
                        },
                    ),
                )
                .await
                .unwrap();
                assert_eq!(images.len(), 3);
                assert_eq!(images[0], json!({"id": "B", "retry_after": 0}));
                assert_eq!(images[1], json!({"id": "A", "data": "d2FybQ=="}));
                assert_eq!(images[2], json!({"id": "C", "data": "cmVhZHk="}));
            });
    }

    #[test]
    fn redirect_requires_the_observed_asset_bucket_and_object_path() {
        let bucket = "github-production-user-asset-6210df.s3.amazonaws.com";
        assert!(
            asset_redirect(&format!("https://{bucket}/123/abc-123.png?signature=test")).is_some()
        );
        for url in [
            format!("http://{bucket}/123/a"),
            format!("https://{bucket}.example/123/a"),
            format!("https://{bucket}/123/a/b"),
            format!("https://{bucket}/123/a%2fb"),
            format!("https://{bucket}:443/123/a"),
            "https://127.0.0.1/123/a".into(),
        ] {
            assert!(asset_redirect(&url).is_none());
        }
    }

    #[test]
    fn ready_tile_finishes_while_duplicate_slow_tiles_share_one_fill() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let cache = PreviewCache::default();
                let body = format!("![ready]({PREFIX}A) ![held]({PREFIX}B)");
                let fills = std::cell::Cell::new(0);
                let slow = || {
                    cache.collect_images("scope", &body, vec!["B".into()], |_| {
                        fills.set(fills.get() + 1);
                        async {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                            Ok(bytes::Bytes::from_static(b"slow"))
                        }
                    })
                };
                let fast = async {
                    let result = tokio::time::timeout(
                        Duration::from_secs(1),
                        cache.collect_images("scope", &body, vec!["A".into()], |_| async {
                            Ok(bytes::Bytes::from_static(b"fast"))
                        }),
                    )
                    .await
                    .unwrap();
                    assert!(result[0]["data"].is_string());
                };
                let (first, second, ()) = tokio::join!(slow(), slow(), fast);
                assert_eq!(first, second);
                assert!(first[0]["data"].is_string());
                assert_eq!(fills.get(), 1);
            });
    }

    #[test]
    fn proof_generation_changes_with_login_or_credential() {
        use super::super::super::{Access, credential};
        let owner = Service::new("unused".into(), "unused".into());
        let settings =
            serde_json::from_value(json!({"repositories": ["o/r"], "token": "fixture-one"}))
                .unwrap();
        let mut access = Access {
            credential: credential(&settings),
            settings,
            watch: None,
            login: "viewer".into(),
            owner: "o".into(),
            name: "r".into(),
        };
        let original = owner.preview_generation(&access);
        access.login = "other".into();
        assert_ne!(owner.preview_generation(&access), original);
        access.login = "viewer".into();
        access.settings.token = "fixture-two".into();
        access.credential = credential(&access.settings);
        assert_ne!(owner.preview_generation(&access), original);
    }

    #[test]
    fn source_rechecks_distinguish_throttling_from_denial() {
        use reqwest::{StatusCode, header::HeaderMap};
        let mut headers = HeaderMap::new();
        assert!(recheck_retryable(StatusCode::TOO_MANY_REQUESTS, &headers));
        assert!(recheck_retryable(StatusCode::BAD_GATEWAY, &headers));
        assert!(!recheck_retryable(StatusCode::NOT_FOUND, &headers));
        assert!(!recheck_retryable(StatusCode::FORBIDDEN, &headers));
        headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        assert!(recheck_retryable(StatusCode::FORBIDDEN, &headers));
    }

    #[test]
    fn html_reference_immediately_after_details_summary() {
        let body =
            format!("<details>\n<summary>Photo</summary>\n<img src=\"{PREFIX}A\">\n</details>");
        assert_eq!(references(&body).collect::<Vec<_>>(), ["A"]);
        assert!(references(&format!("<!--\n{body}\n-->")).next().is_none());
        assert!(
            references(&format!("```html\n{body}\n```"))
                .next()
                .is_none()
        );
    }

    #[test]
    fn html_references_require_canonical_image_tokens() {
        let tag = format!(r#"<img width="464" height="120" alt="image" src="{PREFIX}A" />"#);
        let body = format!("before\n\n{tag}\n\nafter <img src=\"{PREFIX}B\">");
        assert_eq!(references(&body).collect::<Vec<_>>(), ["A", "B"]);
        for inert in [
            format!("`{tag}`"),
            format!("```html\n{tag}\n```"),
            format!("<!--\n{tag}\n-->"),
            format!("\\{tag}"),
            format!(r#"<img src="{PREFIX}A?x">"#),
            format!(r#"<img src="{PREFIX}A" onerror="x">"#),
            format!(r#"<img src="{PREFIX}A" src="{PREFIX}B">"#),
            r#"<img src="https://example.com/a">"#.into(),
        ] {
            assert!(references(&inert).next().is_none(), "{inert}");
        }
    }

    #[test]
    fn only_canonical_image_destinations_are_references() {
        let body = format!(
            "![a]({PREFIX}A) ![a]({PREFIX}A) ![b]({PREFIX}B) [link]({PREFIX}C) `![code]({PREFIX}D)` ![query]({PREFIX}E?x) ![slash]({PREFIX}F%2fG)"
        );
        assert_eq!(references(&body).collect::<Vec<_>>(), ["A", "A", "B"]);
    }
}
