# GitHub

The ev server can read and write a GitHub repository's issues and pull
requests on behalf of its owner, with a credential that only the server
holds. Clients, such as the iOS app, browse, comment, and follow a failed
check to its job's log through the server without a checkout, a session,
or a GitHub credential of their own. A pull request can also be a
session's input. This page covers the configuration, what the routes do,
and how writes survive lost replies.

## Configure the server

Create `$EV_HOME/github.json` (`EV_HOME` defaults to `~/.ev`) with mode
`0600`. On a machine where the GitHub CLI is logged in, the repositories
are enough:

```json
{
  "repositories": ["cirocosta/ev"]
}
```

ev then uses the token that `gh auth token --hostname github.com` prints.
It asks again after five minutes, so a new `gh auth login` applies within
that; a failed ask stands for 30 seconds. `gh` gets 5 seconds to answer
before it is stopped. The CLI's login is sent only to GitHub.com: a file
that sets `api_url` or `web_url` to another service needs its own token,
and is refused before `gh` is asked. To use another credential, give it as
`token`:

```json
{
  "token": "github_pat_...",
  "repositories": ["cirocosta/ev"]
}
```

| Field | Meaning |
| --- | --- |
| `token` | Optional for GitHub.com: without it, the GitHub CLI's login. Required for any other `api_url`. Reads need repository read access; writes need issue and pull request write access; logs need Actions read access. |
| `repositories` | The `owner/name` repositories the server may act on. A request for any other repository answers `403` before GitHub is asked. |
| `api_url` | Optional; `https://api.github.com` by default. For GitHub Enterprise, its `/api/v3` address. |
| `web_url` | Optional; `https://github.com` by default. Pull request addresses must be on its host. |
| `warm_pull_requests_per_hour` | Optional; default 900, maximum 1200. Rolling one-hour attempt ceiling for warm open PR reads, explicit refreshes and opt-in live tails, shared across the server's configured GitHub credential/origin. `0` disables warming and the opt-in path, not the original list. |

Both addresses must be HTTPS, or HTTP on a loopback address for a test
double. The server reads the file on every request, so a replaced token or
a removed repository applies to the next request. It never returns the
token. The opt-in open PR list can serve a server-local snapshot; see
[the warm list contract](http-api.md#warm-github-pull-requests). The server
reconciles it about every five minutes with jitter and backs off on GitHub
rate limits. Background checks give never-tried repositories the first turn,
then prefer the oldest attempt, while reserving at least one attempt for
interactive reads. A budget of `1` allows only on-demand reads. The server
looks for `gh` on its own path, then in
`/opt/homebrew/bin`, `/usr/local/bin` and `/usr/bin`.

**The token acts as you on GitHub.** Any client admitted by the server
can comment and edit through it in the listed repositories.

## Read

`GET /v1/github` names the account and the repositories. Lists of issues
and pull requests come a page at a time; the answer's `next` is the page
to ask for next. GitHub's issue list includes pull requests, which the
server leaves out, following up to three upstream pages for a page that
shows something. A pull request's state is `draft`, `open`, `closed`, or
`merged`.

Each item carries `actions`: whether the server's account may comment,
edit, close, or reopen it, from its permission and the item's state.
GitHub still decides; a refusal arrives as an error.

A pull request's detail keeps general comments, reviews, and inline
review threads apart. A thread has its file, side, line, the commit it
was written on, `outdated` when its anchor is gone from the head, and
`resolved` when GitHub's GraphQL API answered (`null` otherwise).

`GET .../pulls/{n}` returns `head_sha` and `base_sha` alongside the
discussion. The server checks both SHAs before and after collecting the
discussion, including thread resolution. It answers `409` if the reads
return different head or base SHAs. GitHub's discussion is live, not an
atomic snapshot. Reload the detail on conflict, and place inline threads
on a diff only when both SHAs match the files page.

## Changed files

`GET .../pulls/{n}/files?page=1` lists up to 20 files in GitHub's order.
Omit `page` to start at 1 and pass `next` back as `page` to continue.
The response includes `repository`, `number`, `page`, `next` (`null` at
end), and the PR totals `changed_files`, `additions`, and `deletions`.
GitHub lists at most 3,000 files even if the PR has more.

Each row in `items` has `path`, `previous_path` (the old name for a
rename, otherwise `null`), `status`, `additions`, `deletions`, `patch`,
and `patch_state`:

| `patch_state` | `patch` |
| --- | --- |
| `available` | The patch as returned by GitHub, at most 32 KiB of UTF-8. |
| `too_large` | `null`: the server dropped the whole patch, not just its tail. |
| `unavailable` | `null`: GitHub supplied no text, as with binary files, some large diffs, and changes without hunks. |

Each page includes `head_sha` and `base_sha`. The server checks these
before and after fetching files and answers `409` if either changed.
GitHub's list is live, not an atomic snapshot. Reload from page 1 on a
conflict or if either SHA differs between pages; do not combine pages
from different revisions.

## Checks and logs

`GET .../pulls/{n}/checks` reads the head commit's check runs and commit
statuses. Each source says whether it was read whole (`coverage`), and
`missing` names a source that failed. `summary` is `failed` as soon as any
read row failed, and `passed` only when both sources were read whole and
every row passed; `partial`, `pending`, `empty`, and `unknown` say the
rest. Conclusions stay distinct: failure, cancellation, timeout, action
required, skipped, and neutral. A check run and a status with the same
name stay two rows.

For a GitHub Actions check run, `actions` holds the workflow run, the job,
its attempt, and every attempt of the job in that run, so a partial rerun
shows which jobs are from which attempt. `GET .../jobs/{job}` adds the
steps, the failing step, and the check run's annotations.

`GET .../jobs/{job}/log` reads the log only when asked. GitHub answers
with a short-lived download address; the server follows it without the
credential and asks for a new one once if it has expired. It returns a
segment of at most 256 KiB (48 KiB by default) on line boundaries;
without `offset`, the segment starts a little above the first line
GitHub marks as an error, else it is the log's end. `state` says why a
log has no text: `not_yet`, `inaccessible`, `unavailable` (expired,
deleted, or never kept), `too_large` (over 32 MiB), or `error`. Download
addresses and log text are not logged.

## Write

A client chooses a 32-character lowercase hexadecimal operation id, keeps
it with its draft, and sends the write:

```sh
curl -H "Authorization: Bearer $token" -H 'X-Ev-Client: me' \
  -d '{"id":"'"$(openssl rand -hex 16)"'","kind":"comment.create","number":7,"body":"Thanks"}' \
  http://127.0.0.1:7448/v1/github/repos/OWNER/NAME/operations
```

| `kind` | Fields |
| --- | --- |
| `issue.create` | `title`, optional `body` |
| `pull.create` | `title`, `head`, `base`, optional `body`, `draft`, `labels` (string array) |
| `issue.labels.update` | `number`, `add`, `remove` (both string arrays, at least one nonempty) |
| `pull.labels.add` | `number`, nonempty `add` (string array); repair an existing PR |
| `issue.update`, `pull.update` | `number`, and any of `title`, `body`, `state` (`open` or `closed`), optional `expect` |
| `comment.create` | `number`, `body`: a comment on an issue or pull request |
| `comment.update` | `comment_id`, `body`, optional `expect` |
| `review_comment.create` | `number`, `body`, `path`, `side`, `line`, `commit_id` |
| `review_comment.reply` | `number`, `comment_id` (the thread's first comment), `body` |
| `review_thread.set_resolution` | `number`, numeric root `comment_id`, opaque `thread_id`, and explicit boolean `resolved` |
| `pull.mark_ready` | `number`, and the opaque `pull_node_id` and `viewer_node_id` from `GET .../pulls/{n}/ready` |

For `review_comment.create`, send the repository-relative `path` as
listed in the diff and the positive source `line`: use `LEFT` for a
deletion and `RIGHT` for an addition or unchanged context. This is not a
position within the patch. Pass the full
40-character `head_sha` of the diff being reviewed as `commit_id`;
the server does not substitute the latest head. GitHub decides whether
the anchor is valid and whether the credential may write it.

The answer is the operation's status; `phase` is `applied` (with
`receipt`), `rejected` (with `error`), or `unknown`. The same request again
returns the same operation; the same id with other content answers `409`.
`GET /v1/github/operations/{id}` observes it.

```mermaid
stateDiagram-v2
    [*] --> queued: recorded with the credential
    queued --> rejected: refused, or new credential
    queued --> claimed: recorded before sending
    claimed --> applied: GitHub confirms
    claimed --> rejected: GitHub refuses
    claimed --> unknown: reply lost, or server stopped
    unknown --> applied: marker found
```

**Nothing is sent twice.** The server records the operation, its
fingerprint, and the submitting credential, then records the claim, then
sends one request. A lost reply, or a `claimed` record found after a
restart, makes the outcome `unknown`. A created comment, issue, or pull
request carries a hidden marker, `<!-- ev-operation:ID -->`; finding it,
by the same account, settles the write as applied. A missing marker
proves nothing, since GitHub's lists lag, so an unknown write stays
unknown until a later look finds it. Text edits carry no marker and stay unknown after a lost reply. Thread
resolution is different: a verified read of the desired state settles it
as `applied` with `reconciled: true`, without attributing the change to EV.
The opposite state or an unverifiable read leaves it unknown. Sending anew is the person's choice, under a
new id. A queued write is never sent under a replaced token or to a
changed `api_url`, and an unknown write is looked for only at the address
it was sent to.

An operation's status, with its receipt or a conflict's `current` text,
is shown only while its repository is listed and the token and `api_url`
are the ones that submitted it. Otherwise a queued write is rejected with `403`, a
rejected one answers `403`, and one that may have been applied answers
`503` with nothing of its status: a client must not take that for a
refusal. The same configuration again shows the status. At startup,
the server sends queued writes and looks for unknown ones; a queued write
more than an hour old is rejected instead.

An edit's `expect` holds the values it was made from. If GitHub's copy
differs, the edit is rejected with `error.code` `conflict` and `current`.
GitHub has no compare-and-swap for these edits: the check runs just before
the request, so a change in between can still be replaced.

## Review thread resolution

Live discussion can add `resolution_target` with `thread_id`,
`viewer_can_resolve`, and `viewer_can_unresolve`. The row `id` remains the
numeric root for replies. Old GHES can still supply read-only resolution
state; a missing target never grants permission. The owner verifies the
configured repository, PR, node and root before sending a mutation. A
verified already-matching state needs no mutation. Applied receipts contain
`number`, `comment_id`, `thread_id`, and the observed `resolved` state.

Mac follow-on: Conversation and Changes share one action owner and one
in-flight action, with one menu per existing row. Offer only the action
appropriate to the observed state with its corresponding viewer permission.
Fence eligibility by current owner and shared read generation: invalidate
on owner replacement, reconnect, downgrade or refresh, ignore late older
completions, and recheck at click/send even for an already-open menu. Keep
retained discussion and diff pages visible but not actionable from stale
capabilities. Refresh shared discussion, not diff pages, on completion;
never optimistically flip the state or report uncertainty as refusal. A
new send after uncertainty requires a new explicit user action and ID.

For a native simulator fixture, run `python3 scripts/github-fixture.py`
and point the owner's `github.json` at the printed local address for
`fixture/app`. Use PR 42: root 71 starts resolved and can be reopened and
resolved again; the outdated root 73 has no permission. Restart the fixture
with `--drop-thread` to lose the first accepted mutation reply and check
status reconciliation without resending. Retain a loaded Changes page and
an open menu while replacing or downgrading the owner; neither view may
send using the retained projection, including after a late old response.
Only a fresh current-owner read with permission may restore the action.
These UI checks belong to the Mac follow-on.

## Marking a pull request ready

`github-pull-ready-v1` in `/v1/info` advertises this protocol.
`GET .../pulls/{n}/ready` answers `{number, ready}`. `ready` holds
`pull_node_id` and `viewer_node_id` only while GitHub reports an open draft
the account may update; otherwise it is null. The detail does not include
it, so reading a draft never waits for this GraphQL read.

A `pull.mark_ready` write pins both IDs. Before it dispatches, the owner reads
the pull request and viewer again. A changed ID, a closed or merged PR,
or a missing permission rejects the write; a PR that is already ready
settles as `applied` with no mutation. Status reads answer `503` while
the configured account or the pinned viewer differs. Receipts carry
`ready_outcome`: `marked_ready`, `already_ready`, or `ready_on_github`.

`GET /v1/github/operations/{id}/ready-status` observes the write and never
dispatches it. A queued record stays `queued`; replaying the identical
request sends it once, after the fresh checks. An `unknown` outcome is
settled as `applied` with `reconciled: true` only when GitHub shows the PR
ready, and `ready_observation` reports what the check saw (`ready`,
`still_draft`, `closed` or `merged`). A settled receipt read again adds
`historical: true`, since the PR may have changed since. A missing record
answers `404`; it does not prove that nothing was sent.

## Selecting labels

Read-only viewers can browse; mutations require `triage`, `write`,
`maintain`, or `admin`. GitHub can still refuse a write.

`github-label-selection-v1` in `/v1/info` advertises this protocol, not
repository access. `GET /v1/github/repos/{owner}/{name}/labels?page=N`
reads one catalog page (up to 100 labels). `page` defaults to 1 and must
be a positive `u32`. The response is `{labels, next_page}`: each label
has `name`, six hex digits `color` without `#`, and `description` (string
or null). Pass the numeric `next_page` back as `page`; null ends the list.

Send writes to `POST /v1/github/repos/{owner}/{name}/operations`:

| `kind` | Fields in addition to `id` and `kind` |
| --- | --- |
| `pull.create` | `title`, `head`, `base`, optional `body`, `draft`, `labels` (string array) |
| `issue.labels.update` | Positive `number`, `add` and `remove` string arrays, at least one nonempty |
| `pull.labels.add` | Positive `number`, nonempty `add` string array; existing PR only |

Use a 32-character lowercase hex operation ID. Each request takes up to
20 names total, each nonblank and at most 256 UTF-8 bytes with no control
characters. Names must be distinct across arrays by Unicode lowercase
comparison. Issue triage applies only the specified delta.

The normal operation status envelope is unchanged. Explicit label writes
return `receipt: {number, label_steps}` once the target is verified, and
null before then. A labeled create adds `label_steps` to the usual PR
receipt after ev verifies its positive `number`. Omitted or empty `labels`
leave the create receipt unchanged. Each step has `action` (`add` or
`remove`), `names` (one batch for add, one name per remove), `phase`
(`queued`, `claimed`, `applied`, `rejected`, `unknown`, or `skipped`),
and `error` (null or `{code, message}`). These are write outcomes, not a
snapshot of item labels.

A verified PR create stays `applied` even while its label step is `queued`
or `claimed`, or if it settles as `rejected` or `unknown`. `finished` is
empty until the step settles. Explicit label operations are `applied`
only if all steps succeed; earlier successes remain in partial receipts.
Poll `GET /v1/github/operations/{id}` or replay the identical request to
recover status. An uncertain dispatch is never repeated. Before a repair
or fresh Apply, read the item's current labels again and submit only the
confirmed remaining delta under a new ID. Never create another PR to fix
its labels.

## GitHub issues as session inputs

```sh
ev --input app=git:https://github.com/OWNER/REPO#main \
  --input issue-42=github-issue:https://github.com/OWNER/REPO/issues/42 \
  --input issue-57=github-issue:https://github.com/OWNER/REPO/issues/57 \
  "plan a fix using issue-42/issue.json and issue-57/issue.json"
```

Each issue input copies its title, description, state and comments into
`NAME/issue.json`. The `complete` flag says whether the comments fit in the
server's discussion read. An input URL must use the configured GitHub web
origin and name an allowed repository. The server reads it through its
configured GitHub API and keeps the capture for retries of the same
session. Each checkout is a separate Git input.

## A pull request as a session input

```sh
ev --input pr=github-pr:https://github.com/cirocosta/ev/pull/123 \
  "address the unresolved review comments"
```

The session gets:

```text
pr/
  pull-request.md     # title and description
  metadata.json       # repository, number, author, state, base and head
  conversation.json   # general comments
  reviews.json        # reviews and inline threads
  checkout/           # the head on ev/task/SESSION_ID
```

The server reads the pull request's pins and every discussion page, then
fetches the head through the base repository's `refs/pull/N/head`, which
also serves forks, and reads the pins again. A head that moved meanwhile
is captured afresh, up to three times. Discussion is read page by page
after the pins and may be newer than the code; `metadata.json` says when.
The base commit is in the checkout for a diff. Once the session records
the input, a retry finishes from the captured volume and the cached
checkout without GitHub. The token is in no journal, Git configuration,
or captured file. The Git fetch uses the server account's own Git
credentials, not the token.

## Verification

The models of the write ledger, the client's draft, and the stale-answer
fences are in [specs/github](../specs/github); `specs/github/check.sh`
runs TLC on each with its broken variants, and each broken variant must
fail with the violation its `expect` line names. `check-test.sh` shows
that a typo or a missing module fails the check. The iOS UI tests that drive
these pages are `GitHubTests` in `apps/ios/EvMobileUITests`, against
[github-fixture.py](../scripts/github-fixture.py);
[github-drop-proxy.py](../scripts/github-drop-proxy.py) loses a real
comment's reply for the retry evidence.

## Related

- [HTTP API routes](http-api-routes.md#github)
- [Volumes](volumes.md)
- Source: [github.rs](../crates/ev-session/src/github.rs),
  [writes.rs](../crates/ev-session/src/github/writes.rs),
  [pull.rs](../crates/ev-session/src/volumes/pull.rs)
