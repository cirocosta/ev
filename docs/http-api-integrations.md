# HTTP API integration routes

See the [main route reference](http-api-routes.md) for the access legend,
server and session routes.

## GitHub
These routes act with the server's GitHub credential: the token in `$EV_HOME/github.json`, or else the machine's GitHub CLI login. Without either they answer `503`. If the file lists `repositories`, any other repository answers `403`.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/github` | client | The account and the repositories `github.json` lists; empty if it lists none. |
| `GET /v1/github/repos/{owner}/{name}` | client | The account's permission in the repository and separate `open_issues` and `open_pulls` totals when GitHub provides them. A draft pull request counts as open. An unknown total is null. Use `view=viewer` for account and branch metadata or `view=counts` for totals alone. |
| `GET /v1/github/repos/{owner}/{name}/labels` | client | Read a page of the label catalog. |
| `GET /v1/github/repos/{owner}/{name}/issues` | client | A page of issues. Query: `state` (`open`, `closed`, `all`), `page`. |
| `GET /v1/github/repos/{owner}/{name}/issues/{n}` | client | An issue with its comments and the actions the account may take. |
| `GET /v1/github/repos/{owner}/{name}/pulls` | client | A page of pull requests; the same query. Open pulls also support the opt-in [warm list](http-api.md#warm-github-pull-requests). |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}` | client | A pull request with comments, reviews, and inline threads, and, when GitHub gives them, its commits and the head's checks. `item.actions` reports `comment`, `edit`, `close`, `reopen`, `approve`, and `merge` flags. `item.mergeable_state` is GitHub's merge standing or null. `merge_methods` lists the repository's available methods: `squash`, `merge`, or `rebase`. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/ready` | client | Check whether the account can mark the draft ready. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/files` | client | Changed files with bounded patches and diff revisions. Query: `page`. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/checks` | client | Check runs and statuses of the head, with their coverage. |
| `GET /v1/github/repos/{owner}/{name}/jobs/{job}` | client | An Actions job: attempt, steps, annotations. |
| `GET /v1/github/repos/{owner}/{name}/jobs/{job}/log` | client | A job log segment. Query: `offset` (forward) or `before` (backward), optional `limit`. |
| `GET /v1/github/repos/{owner}/{name}/runs/{run}/jobs` | client | The jobs of one attempt. Query: `attempt`. |
| `POST /v1/github/repos/{owner}/{name}/operations` | client | Submits a write or resumes the same `id`, which may dispatch queued work; at most 6400 KiB. Includes review thread resolution and `pull.merge`, which needs the head (`commit_id`), the `base` branch and a `merge_method`. |
| `POST /v1/github/repos/{owner}/{name}/images` | client | Uploads a PNG, JPEG or GIF as raw bytes and returns its GitHub asset URL. Requires GitHub.com and repository write access. At most 10 MiB. |
| `POST /v1/github/repos/{owner}/{name}/image-previews` | client | Fetch a repository-scoped GitHub image preview; body at most 1 KiB. |
| `GET /v1/github/operations/{id}` | client | A write's status; queued work may be resumed and unknown outcomes reconciled. |
| `GET /v1/github/operations/{id}/ready-status` | client | Observe an uncertain mark-ready write without resending it. |
| `GET /v1/github/repos/{owner}/{repo}/operations/{id}` | client | Observe a write in that repository without dispatching anything; positive reconciliation evidence is returned as `observed_receipt` while the stored phase stays unchanged. |

For a readable job log, `segment.offset` and `segment.end` are byte offsets
in the original log, not character positions. Use the current `end` as
the next `offset`, or its `offset` as the previous page's exclusive
`before`. The two query fields are mutually exclusive. Pages stay within
the byte limit and keep UTF-8 boundaries; a very small limit can yield
an empty previous page. With neither cursor, the first error or tail
chooses the window. See [Tools](tools.md#github) for reader workflows.

## MCP servers
These routes manage MCP server definitions. Each takes an optional `?cwd=` that names the workspace whose configuration to use; the default is the server's working directory.

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/mcp-servers` | client | Usable servers. A network caller sees no fingerprints and no error detail. |
| `POST /v1/mcp-servers/probe` | local | The same list plus `health`, from connecting to each server, within 20 seconds. |
| `GET /v1/mcp-servers/{name}` | local | One server's entry and definition. |
| `PUT /v1/mcp-servers/{name}` | local | Adds a server. The body is its definition. |
| `PATCH /v1/mcp-servers/{name}` | local | Enables or disables it. Body: `enabled`. |
| `DELETE /v1/mcp-servers/{name}` | local | Removes it. |
| `PUT /v1/mcp-servers/{name}/trust` | local | Approves or rejects a project server's exact definition. Body: `fingerprint`, `approved`. |

## SSH
These routes set up servers on machines reached over SSH; see [Remote work](remote.md).

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/ssh/aliases` | local | Host aliases from `~/.ssh/config` and `/etc/ssh/ssh_config`. |
| `POST /v1/ssh/operations` | local | Begins an operation and answers `202`. Body: `id`, `host`, `config`, `socket`, `action`, `previous`. An `id` reused for another request answers `409`. |
| `GET /v1/ssh/operations/{id}` | local | The operation's current state. |
| `DELETE /v1/ssh/operations/{id}` | local | Cancels the operation. |
