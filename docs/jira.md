# Jira ticket browsing

The ev server can list your assigned Jira Cloud tickets and walk their parent
and child relationships. No checkout or session is needed. This API is
read-only; it does not capture tickets into session volumes.

## Configure the server

Create `$EV_HOME/jira.json` (`EV_HOME` defaults to `~/.ev`). Make it owned by
the ev server account with mode `0600`. For example:

```json
{
  "site": "https://acme.atlassian.net",
  "email": "me@example.com",
  "token": "your-atlassian-api-token"
}
```

Use a Jira Cloud API token for Basic authentication at the tenant origin
(a token without scopes). Scoped tokens that require Atlassian's API gateway
are not supported. The site must be an HTTPS origin, without a path, query,
fragment, or embedded credentials. HTTP on a literal loopback IP is allowed
for fixtures only. The server does not follow redirects or use proxy settings
for these requests.

**Every client admitted by ev reads Jira as this account.** The mine list
filters by assignee; it does not restrict which individual issues clients can
open. Jira's issue visibility and project permissions are the limit. Configure
this only on a server whose admitted clients you trust with that access.

The server reads `jira.json` on the next request after a replacement or
removal. It does not cache or journal Jira reads, and does not return the
credential. `GET /v1/info` advertises `jira-browse-v1` when the local settings
are valid; this does not mean Jira has accepted the credential.

## Browse

- `GET /v1/jira/mine` lists tickets assigned to the account that are not in
  Done, or were resolved within the last 14 days, newest update first.
  The response is `{"items":[...],"next_cursor":...}`. Pass the opaque
  `next_cursor` as a URL-encoded `cursor` query parameter until it is `null`.
  A page can have fewer than 50 rows and still have a successor.
- `GET /v1/jira/issues/{key}` returns the ticket plus up to 100 direct
  `children`. A child's `parent` points back up the tree. This is one issue
  read and one child search, not a detail request per child. Children are not
  paginated by this endpoint. `children_truncated` is true when Jira reports
  that more children are available beyond this page.

A list item has `key`, `summary`, `status` (`name`, `category`: `new`,
`indeterminate`, or `done`), `type` (`name`, `subtask`, `hierarchy_level`),
`priority` (name or `null`), `updated`, and `url` (the Jira browse page).
`parent`, when present, has `key`, `summary`, and `type`. Details add
`description` (Markdown or `null`), `assignee` and `reporter` (each
`{account_id, display_name}` or `null`), `labels`, `created`, and `children`
(with the list item shape). The description renderer preserves lists, links,
code blocks, and status text. It renders inline cards as links without
fetching previews, and does not embed Jira media.

| HTTP | `code` | Meaning |
| --- | --- | --- |
| 404 | `jira_unconfigured` | The server has no `jira.json`. |
| 503 | `jira_configuration` | Check the file contents, owner, and mode. |
| 403 | `jira_inaccessible` | Jira refused access. Check the credential and permissions. |
| 404 | `not_found` | The issue is missing or not visible to the configured account. |
| 400 | `invalid` | Invalid issue key or cursor. |
| 503 | `jira_busy`, `jira_rate_limited` | Try again later. |
| 502 | `jira_upstream` | Jira timed out or did not return a usable response. |

See [HTTP API routes](http-api-routes.md#jira) for authentication and routes.
