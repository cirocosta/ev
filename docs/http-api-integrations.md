# Integration routes

Use the [same access rules](http-api-routes.md) as the session API.
The server uses its configured accounts. Check the repository, target
revision and available actions before sending a write.

The two GitHub operation reads differ. To inspect an operation without
dispatching queued work, use the repository-scoped URL. Try the
[lost reply example](github.md#recover-a-lost-reply) with a local fixture.

## GitHub

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/github` | client | List the account and configured repositories. |
| `GET /v1/github/repos/{owner}/{name}` | client | Read permissions and separate issue and pull request counts. |
| `GET /v1/github/repos/{owner}/{name}/labels` | client | Page through repository labels. |
| `GET /v1/github/repos/{owner}/{name}/issues` | client | List issues by `state` and `page`. |
| `GET /v1/github/repos/{owner}/{name}/issues/{n}` | client | Read one issue, comments and permitted actions. |
| `GET /v1/github/repos/{owner}/{name}/pulls` | client | List pull requests by `state` and `page`. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}` | client | Read one pull request with reviews, threads and comments. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/ready` | client | Check permission to mark a draft ready. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/files` | client | Page through files with bounded patches and diff revisions. |
| `GET /v1/github/repos/{owner}/{name}/pulls/{n}/checks` | client | Read checks and statuses for the head, including coverage. |
| `GET /v1/github/repos/{owner}/{name}/jobs/{job}` | client | Read a job attempt, steps and annotations. |
| `GET /v1/github/repos/{owner}/{name}/jobs/{job}/log` | client | Read log bytes forward from `offset` or backward from `before`. |
| `GET /v1/github/repos/{owner}/{name}/runs/{run}/jobs` | client | List jobs for a run's `attempt`. |
| `POST /v1/github/repos/{owner}/{name}/operations` | client | Submit or resume a write with a stable ID. Limit 6,400 KiB. |
| `POST /v1/github/repos/{owner}/{name}/images` | client | Upload a PNG, JPEG or GIF and get its GitHub URL. |
| `POST /v1/github/repos/{owner}/{name}/image-previews` | client | Preview a repository image. Request limit 1 KiB. |
| `GET /v1/github/operations/{id}` | client | Check status. May resume queued work or reconcile an uncertain outcome. |
| `GET /v1/github/operations/{id}/ready-status` | client | Check an uncertain mark-ready request without sending it again. |
| `GET /v1/github/repos/{owner}/{repo}/operations/{id}` | client | Observe a repository write without dispatch. |

## MCP servers

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/mcp-servers` | client | List usable servers. Network clients receive less detail. |
| `POST /v1/mcp-servers/probe` | local | Check reachability and return health with the list. |
| `GET /v1/mcp-servers/{name}` | local | Read one entry and definition. |
| `PUT /v1/mcp-servers/{name}` | local | Add a definition. |
| `PATCH /v1/mcp-servers/{name}` | local | Set `enabled`. |
| `DELETE /v1/mcp-servers/{name}` | local | Remove a server. |
| `PUT /v1/mcp-servers/{name}/trust` | local | Approve or reject a project definition by `fingerprint`. |

## SSH

| Method and path | Access | Purpose |
| --- | --- | --- |
| `GET /v1/ssh/aliases` | local | List aliases from user and system SSH configuration. |
| `POST /v1/ssh/operations` | local | Start a worker operation. HTTP 202 means accepted. |
| `GET /v1/ssh/operations/{id}` | local | Check operation progress. |
| `DELETE /v1/ssh/operations/{id}` | local | Cancel the operation. |
