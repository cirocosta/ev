# Report bugs from a session

Native agents can call `report_bug` when ev itself behaves unexpectedly. The
call records a report in the current session and returns immediately. A separate,
tool-free investigation reviews recorded evidence and can publish an issue in
[cirocosta/ev](https://github.com/cirocosta/ev/issues).

The investigator diagnoses the transcript. It does not execute reproduction
steps or inspect missing files. Published issues state that no live reproduction
was performed. Expected tool errors and ordinary failures in the user's project
should not produce ev bug reports.

## Setup

Install GitHub CLI (`gh`) on the machine that runs the ev server. Authenticate
that account with access to create issues in `cirocosta/ev`. The server must be
able to find `gh` on its `PATH`; remote clients do not supply authentication.
The publisher always uses `github.com/cirocosta/ev`, including when `GH_HOST`
selects another host for ordinary CLI commands.

Use a native session provider. Each report captures the session's provider and
model settings for investigation; changing the session's selection afterward
does not redirect that investigation to another runtime. The external Claude
Code integration does not expose this tool.

The report action follows the session's normal permission and planning rules.
In `ask` mode, its approval explains that the investigation may publish a public
issue. Once accepted, investigation and publication proceed asynchronously.
Status queries are read-only.

## Submit a report

Example tool arguments:

```json
{
  "summary": "ev lost output from a completed tool call",
  "expected": "The next model request includes the completed tool result.",
  "actual": "The recorded tool result was empty despite a successful command.",
  "details": "This happened after interrupting a parallel batch. The session records the calls and output."
}
```

`action` defaults to `report`. `summary`, `expected`, and `actual` are required;
`details` is optional. The session and source boundary come from ev. The model
cannot select a different session to investigate.

The result contains `report_id`, `status`, and `investigation`. The investigation
ID names its private journal under `$EV_STATE/sessions/bug-reports/`; it is not
an ordinary interactive session. The agent can continue its task after the
report is queued. Repeating the same description in the same session returns
the existing report rather than starting another investigation.

## Check progress

Example status query:

```json
{
  "action": "status",
  "report_id": "11111111111111111111111111111111"
}
```

Replace the example ID with the returned `report_id`. Reports are visible only
through their originating session.

| Status | Meaning |
| --- | --- |
| `queued` | Waiting for investigation |
| `ready` | A validated finding is ready for publication |
| `publishing` | Publication started; its outcome may need reconciliation |
| `submitted` | `issue_url` identifies the created issue or an existing duplicate |
| `dismissed` | The investigator did not find enough evidence of an ev defect |
| `failed` | A safe stage failed; `error` explains the next check |

The worker searches for likely existing issues before diagnosis. A duplicate
finding must name an issue returned by that search; ev then links the existing
issue. This is a bounded search and does not guarantee discovery of every prior
report.

## Recovery and limits

Reports and status transitions live in the session journal. Accepted reports
survive the end of the reporting turn and server restart. Investigation replies
are journaled before publication, so a recovered draft can be reused.

The worker runs one report at a time, with at most 10 attempts per hour per server process. Restarting the server
resets this in-memory hourly allowance. Each
attempt has a 90-second deadline; individual GitHub commands have a 20-second
limit. Failed stages are retried after at least five minutes. These explicitly
requested reports run independently of the automatic Background and Decisions
settings. Stopping the server cancels active work and preserves pending reports.

Publication intent is recorded before the GitHub create request. If the response
is lost, recovery searches issue bodies for the report marker. It never repeats
an uncertain create request. An unresolved outcome remains `publishing`, with
an error explaining that reconciliation will continue. Direct reconciliation is
bounded to 2,000 issue/PR records; reaching that limit produces an error rather
than treating an incomplete listing as proof of absence.

Each session permits one pending report and at most 32 distinct reports. All
arguments together must fit 16 KiB. The summary permits 200 UTF-8 bytes; expected,
actual, and details permit 4,096 UTF-8 bytes each. Investigation input contains at
most the latest 24 nonempty message records through the report boundary, with
at most 2,000 bytes per message and 32 KiB of message text total. Truncation,
matched tool names, and shell completion facts accompany those records. Missing
or omitted evidence must not be inferred as success or failure.

## Public information

Keep credentials, personal data, and unrelated private code out of reports.
The report and investigation input are stored in private local journals and
sent to the captured native model provider. Before diagnosis, the sanitized
report summary is also sent to GitHub issue search to find possible duplicates,
even if the report is later dismissed. ev does not attach environment snapshots,
provider replay, image blobs, or the wholesale transcript to issues. Selected
excerpts and findings still need to be suitable for public disclosure.

The investigator returns structured findings and exact bounded evidence excerpts.
ev validates citations against the supplied records and formats the issue. The
public issue includes the finding, selected excerpts, reporting and investigator
build IDs, investigator platform, reporting provider/model IDs, and session/report
IDs. It does not copy the original report or raw transcript wholesale.

A final filter removes common credential formats, authorization values, private
key blocks, and home-directory usernames. This is not a complete secret detector.
The model must select only material suitable for a public issue. Development
checks use fixture GitHub commands and do not create public test issues.
