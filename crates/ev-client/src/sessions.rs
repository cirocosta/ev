//! Bounded pages of session listings.

use std::fmt::{self, Write as _};

use ev_protocol::{DEFAULT_SESSION_PAGE_SIZE, MAX_SESSION_PAGE_SIZE};
use serde::Deserialize;

use crate::{Client, Error, SESSIONS, SessionInfo, Transport, escape};

/// Filters and position for one page. Omitted limits default to 50.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionPageRequest<'a> {
    pub limit: Option<usize>,
    /// Comma-separated session statuses.
    pub status: Option<&'a str>,
    pub top_level: Option<bool>,
    pub cursor: Option<&'a str>,
}

/// A page and the opaque cursor for the next page, if any.
#[derive(Debug, Clone, Deserialize)]
pub struct SessionPage {
    pub sessions: Vec<SessionInfo>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// A session listing, possibly cut short by a row too large for one page.
#[derive(Debug)]
pub struct SessionListing {
    pub sessions: Vec<SessionInfo>,
    pub incomplete: Option<Error>,
}

impl SessionPageRequest<'_> {
    fn path(&self) -> Result<String, Error> {
        if self
            .limit
            .is_some_and(|limit| !(1..=MAX_SESSION_PAGE_SIZE).contains(&limit))
        {
            return Err(Error::Invalid(format!(
                "session page limit must be between 1 and {MAX_SESSION_PAGE_SIZE}"
            )));
        }
        let mut path = "/v1/session-page".to_string();
        let mut separator = '?';
        let mut add = |param: fmt::Arguments<'_>| {
            write!(path, "{separator}{param}").expect("writing a String cannot fail");
            separator = '&';
        };
        if let Some(limit) = self.limit {
            add(format_args!("limit={limit}"));
        }
        if let Some(status) = self.status {
            add(format_args!("status={}", escape(status)));
        }
        if let Some(top_level) = self.top_level {
            add(format_args!("top_level={top_level}"));
        }
        if let Some(cursor) = self.cursor {
            add(format_args!("cursor={}", escape(cursor)));
        }
        Ok(path)
    }

    fn check(&self, page: SessionPage) -> Result<SessionPage, Error> {
        if page.sessions.len() > self.limit.unwrap_or(DEFAULT_SESSION_PAGE_SIZE) {
            return Err(Error::Decode("session page exceeds requested limit".into()));
        }
        if page.next_cursor.as_deref().is_some_and(|next| {
            next.is_empty() || Some(next) == self.cursor || page.sessions.is_empty()
        }) {
            return Err(Error::Decode("session page did not advance".into()));
        }
        Ok(page)
    }
}

impl Client {
    /// Suggests an owner-side limit after status and parent filters. Callers still
    /// rank and filter the result, and must omit the limit for client-only filters.
    /// A bounded recent listing requires a server with the session page route,
    /// including when an older server speaks the same API version.
    pub fn list_with_recent_hint(
        &self,
        status: &str,
        top_level: bool,
        last: Option<usize>,
    ) -> Result<Vec<SessionInfo>, Error> {
        let listing = self.session_listing(status, top_level, last)?;
        match listing.incomplete {
            Some(error) => Err(error),
            None => Ok(listing.sessions),
        }
    }

    /// Like `list_with_recent_hint`, but exposes a valid prefix when a row
    /// cannot fit in a page. All other failures remain errors.
    pub fn session_listing(
        &self,
        status: &str,
        top_level: bool,
        last: Option<usize>,
    ) -> Result<SessionListing, Error> {
        let complete = |sessions| SessionListing {
            sessions,
            incomplete: None,
        };
        let Some(limit) = last.filter(|n| *n > 0) else {
            return self.list_full(status, top_level).map(complete);
        };
        // Cursors bind the original page limit, even when fewer rows remain.
        let page_limit = limit.min(MAX_SESSION_PAGE_SIZE);
        let mut sessions = Vec::new();
        let mut cursor = None;
        let mut seen = std::collections::HashSet::new();
        let mut restarted = false;
        loop {
            let request = SessionPageRequest {
                limit: Some(page_limit),
                status: (!status.is_empty()).then_some(status),
                top_level: top_level.then_some(true),
                cursor: cursor.as_deref(),
            };
            let page = match self.session_page(&request) {
                Err(Error::Refused { status: 404, .. }) if cursor.is_none() => {
                    return Err(Error::Invalid(
                        "server does not support session paging; update the ev server".into(),
                    ));
                }
                Err(error @ Error::Refused { status: 409, .. })
                    if error.reason() == Some("session_page_changed") && !restarted =>
                {
                    restarted = true;
                    sessions.clear();
                    cursor = None;
                    seen.clear();
                    continue;
                }
                Err(error @ Error::Refused { status: 500, .. })
                    if !sessions.is_empty()
                        && error.reason() == Some("session_page_row_too_large") =>
                {
                    return Ok(SessionListing {
                        sessions,
                        incomplete: Some(error),
                    });
                }
                result => result?,
            };
            sessions.extend(page.sessions.into_iter().take(limit - sessions.len()));
            if sessions.len() == limit {
                break;
            }
            let Some(next) = page.next_cursor else { break };
            if !seen.insert(next.clone()) {
                return Err(Error::Decode("session page cursor cycle".into()));
            }
            cursor = Some(next);
        }
        Ok(complete(sessions))
    }

    fn list_full(&self, status: &str, top_level: bool) -> Result<Vec<SessionInfo>, Error> {
        let path = match (status.is_empty(), top_level) {
            (true, false) => return self.list(),
            (true, true) => format!("{SESSIONS}?top_level=true"),
            (false, _) => format!("{SESSIONS}?status={}&top_level={top_level}", escape(status)),
        };
        self.list_at(&path)
    }

    /// Reads one page. A conflict is returned to the caller.
    /// Callers traversing pages must also detect cycles involving multiple cursors.
    pub fn session_page(&self, request: &SessionPageRequest<'_>) -> Result<SessionPage, Error> {
        request.check(self.get_json(&request.path()?)?)
    }
}

impl Transport {
    /// Reads one page with the same semantics as [`Client::session_page`].
    pub async fn session_page(
        &self,
        request: &SessionPageRequest<'_>,
    ) -> Result<SessionPage, Error> {
        request.check(self.get_json(&request.path()?).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripted::{ok, refused, serve};

    const ROW: &str = r#"{"id":"a","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#;

    #[test]
    fn page_path_distinguishes_omitted_and_explicit_filters() {
        assert_eq!(
            SessionPageRequest::default().path().unwrap(),
            "/v1/session-page"
        );
        let request = SessionPageRequest {
            status: Some(""),
            top_level: Some(false),
            ..Default::default()
        };
        assert_eq!(
            request.path().unwrap(),
            "/v1/session-page?status=&top_level=false"
        );
    }

    #[test]
    fn blocking_page_encodes_filters_and_checks_responses() {
        let body = format!(r#"{{"sessions":[{ROW}],"next_cursor":"next"}}"#);
        let oversized = format!(r#"{{"sessions":[{ROW},{ROW}]}}"#);
        let (client, server) = crate::tests::server(vec![
            body,
            oversized,
            r#"{"sessions":[],"next_cursor":"same"}"#.into(),
        ]);
        let request = SessionPageRequest {
            limit: Some(1),
            status: Some("idle,running"),
            top_level: Some(true),
            cursor: Some("a+b/="),
        };
        let page = client.session_page(&request).unwrap();
        assert_eq!(page.sessions[0].id, "a");
        assert_eq!(page.next_cursor.as_deref(), Some("next"));
        assert!(matches!(
            client.session_page(&request),
            Err(Error::Decode(_))
        ));
        let repeat = SessionPageRequest {
            cursor: Some("same"),
            ..Default::default()
        };
        assert!(matches!(
            client.session_page(&repeat),
            Err(Error::Decode(_))
        ));
        for limit in [0, 101] {
            assert!(matches!(
                client.session_page(&SessionPageRequest {
                    limit: Some(limit),
                    ..Default::default()
                }),
                Err(Error::Invalid(_))
            ));
        }
        let requests = server.join().unwrap();
        assert_eq!(
            requests[0].0,
            "GET /v1/session-page?limit=1&status=idle%2Crunning&top_level=true&cursor=a%2Bb%2F%3D HTTP/1.1\r\n"
        );
        assert_eq!(
            requests[2].0,
            "GET /v1/session-page?cursor=same HTTP/1.1\r\n"
        );
    }

    #[tokio::test]
    async fn async_page_preserves_conflict() {
        let body = format!(r#"{{"sessions":[{ROW}],"next_cursor":"next"}}"#);
        let (transport, mut seen, server) = serve(vec![
            ok(&body),
            refused(
                "409 Conflict",
                r#"{"code":"conflict","reason":"session_page_changed","error":"changed"}"#,
            ),
        ])
        .await;
        let request = SessionPageRequest {
            limit: Some(1),
            ..Default::default()
        };
        let page = transport.session_page(&request).await.unwrap();
        assert_eq!(page.sessions[0].id, "a");
        assert_eq!(page.next_cursor.as_deref(), Some("next"));
        let error = transport
            .session_page(&SessionPageRequest::default())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Refused { status: 409, .. }));
        assert_eq!(error.code(), Some("conflict"));
        assert_eq!(error.reason(), Some("session_page_changed"));
        assert!(
            seen.recv()
                .await
                .unwrap()
                .head
                .starts_with("GET /v1/session-page?limit=1 HTTP/1.1")
        );
        server.await.unwrap();
    }

    #[test]
    fn recent_list_rejects_a_broken_continuation_instead_of_returning_partial_rows() {
        let page = |cursor: &str| {
            (
                200,
                format!(r#"{{"sessions":[{ROW}],"next_cursor":"{cursor}"}}"#),
            )
        };
        let missing = (
            404,
            r#"{"code":"not_found","error":"unknown API route"}"#.to_string(),
        );
        for replies in [
            vec![page("one"), page("two"), page("one")],
            vec![page("one"), missing],
            vec![page("")],
            vec![(200, r#"{"sessions":[],"next_cursor":"next"}"#.into())],
        ] {
            let (client, server) = crate::tests::raw_server(replies);
            assert!(client.list_with_recent_hint("", false, Some(4)).is_err());
            server.join().unwrap();
        }
    }

    #[test]
    fn a_strict_list_never_presents_an_oversized_prefix_as_complete() {
        let too_large = || {
            (
                500,
                r#"{"code":"internal","reason":"session_page_row_too_large","error":"too large"}"#
                    .into(),
            )
        };
        let first = (200, format!(r#"{{"sessions":[{ROW}],"next_cursor":"a"}}"#));
        let (client, server) = crate::tests::raw_server(vec![first, too_large(), too_large()]);
        let error = client
            .list_with_recent_hint("", false, Some(2))
            .unwrap_err();
        assert_eq!(error.reason(), Some("session_page_row_too_large"));
        // No usable prefix on the first page. Do not present an empty list.
        let error = client.session_listing("", false, Some(2)).unwrap_err();
        assert_eq!(error.reason(), Some("session_page_row_too_large"));
        server.join().unwrap();
    }

    #[test]
    fn a_page_404_is_actionable_without_matching_server_text() {
        for body in [
            r#"{"code":"not_found","error":"unknown API route"}"#,
            r#"{"code":"missing","error":"not here"}"#,
            "not JSON",
        ] {
            let (client, server) = crate::tests::raw_server(vec![(404, body.into())]);
            let error = client.session_listing("", false, Some(1)).unwrap_err();
            assert!(
                matches!(error, Error::Invalid(ref message) if message.contains("update the ev server"))
            );
            assert_eq!(
                server.join().unwrap()[0].0,
                "GET /v1/session-page?limit=1 HTTP/1.1"
            );
        }
        let (client, server) = crate::tests::raw_server(vec![(404, "not JSON".into())]);
        assert!(matches!(
            client.session_page(&SessionPageRequest::default()),
            Err(Error::Refused { status: 404, .. })
        ));
        server.join().unwrap();
    }

    #[test]
    fn a_full_listing_keeps_the_full_route() {
        let (client, server) = crate::tests::raw_server(vec![(200, "[]".into())]);
        client.session_listing("idle,running", true, None).unwrap();
        let paths = server.join().unwrap();
        assert_eq!(
            paths[0].0,
            "GET /v1/sessions?status=idle%2Crunning&top_level=true HTTP/1.1"
        );
    }

    #[test]
    fn a_large_listing_restarts_and_stops_before_an_oversized_row() {
        let page = |prefix: &str| {
            let rows = (0..MAX_SESSION_PAGE_SIZE)
                .map(|n| format!(r#"{{"id":"{prefix}{n:03}","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}}"#))
                .collect::<Vec<_>>()
                .join(",");
            format!(r#"{{"sessions":[{rows}],"next_cursor":"next"}}"#)
        };
        let (client, server) = crate::tests::raw_server(vec![
            (200, page("old")),
            (
                409,
                r#"{"code":"conflict","reason":"session_page_changed","error":"changed"}"#.into(),
            ),
            (200, page("new")),
            (
                200,
                format!(r#"{{"sessions":[{ROW},{ROW}],"next_cursor":"too-large"}}"#),
            ),
        ]);
        let listing = client.session_listing("idle", true, Some(101)).unwrap();
        assert!(listing.incomplete.is_none());
        assert_eq!(listing.sessions.len(), 101);
        assert_eq!(listing.sessions[0].id, "new000");
        assert_eq!(listing.sessions[99].id, "new099");
        assert_eq!(listing.sessions[100].id, "a");
        let requests = server.join().unwrap();
        for (index, request) in requests.iter().enumerate() {
            let cursor = if index % 2 == 1 { "&cursor=next" } else { "" };
            assert_eq!(
                request.0,
                format!(
                    "GET /v1/session-page?limit=100&status=idle&top_level=true{cursor} HTTP/1.1"
                )
            );
        }
    }

    #[test]
    fn a_very_large_hint_does_not_expand_the_page_or_preallocate_the_count() {
        let (client, server) =
            crate::tests::raw_server(vec![(200, format!(r#"{{"sessions":[{ROW}]}}"#))]);
        assert_eq!(
            client
                .session_listing("", false, Some(usize::MAX))
                .unwrap()
                .sessions
                .len(),
            1
        );
        assert_eq!(
            server.join().unwrap()[0].0,
            "GET /v1/session-page?limit=100 HTTP/1.1"
        );
    }
}
