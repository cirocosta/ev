# Memory

Memory stores short facts for later turns and sessions. It is enabled by
default for ev's native agent loop. Claude Code uses its own tools instead.

| Scope | Use | Sharing |
| --- | --- | --- |
| Session | Facts needed by this conversation | Survives compaction; stays with the session |
| Project | Repository conventions and recurring fixes | Shared by sessions with the same repository identity |
| Machine | Local toolchains, paths, and constraints | Stays on that machine |

Project identity follows the repository origin, so independent checkouts can
reuse facts. Project memory synchronizes through connected tailnet servers;
SSH worker discovery does not synchronize memory. Treat a project fact as
shared information, not a private note for one checkout.

## Add and manage facts

Ask the model to remember a verified fact, such as:

> Remember for this project that integration tests require TZ=UTC.

The `memory` tool can add, update, forget, and search facts. In the viewer,
you can also add, edit, move, or forget them and review consolidation proposals.
Keep facts short and specific. A fact is limited to 300 Unicode characters and
five tags. A session holds at most 100 facts; a project or machine scope holds
at most 200.

Background consolidation merges duplicates and revises unclear facts. These
changes have history and can be undone. Moving a fact to a broader scope or
forgetting an obsolete fact requires accepting a proposal. Consolidation uses
the [Background assignment](subagents-and-routines.md#background-summaries).

## Privacy and storage

Do not store credentials, tokens, or personal data as facts. ev rejects some
secret-like patterns; this does not detect every secret. Recalled facts become
part of model context and are sent to the selected provider.

Session facts live in the session's event log. Machine and project facts live
under `$EV_STATE/memory/`, with the default state directory at
`~/.local/state/ev`. Manage facts through ev instead of editing those files.

## Disable memory

Set `EV_MEMORY=off` in the server's environment, or merge this setting into
`$EV_HOME/settings.json`:

```json
{
  "memory": false
}
```

Restart the server after changing this startup setting, once active work has
finished. Disabling memory does not erase previously recorded facts or provider
requests. See [configuration](configuration.md) for paths and restart behavior.
