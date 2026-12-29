# ev

ev is a remote-first coding workspace for your own development machines.
From your iPhone, Desk or a terminal, choose a machine and start a
session with a goal. Work stays on that machine. Come back to the same
conversation from any of the three.

Use a session for a task you can finish and archive. Return to a
machine's assistant for ongoing work across projects. EV-created
workspaces are disposable; a session's conversation history is durable.

## From GitHub issue to fix

Ask your [assistant](docs/assistants.md) to triage a GitHub backlog and
pick the next issues to tackle. On your [paired iPhone](docs/ios.md#pair-a-phone),
open an issue and choose **Plan a fix** from its **Actions** menu. This
sets up a session with a planning prompt, the issue link and a
[checkout of its repository](docs/workspaces.md) as the working copy.

To start from a terminal instead, name a saved remote and a directory
on that machine:

```sh
ev ask --remote build --cwd /srv/ledger --detach \
    'Fix the daily totals test. Run all tests and show the diff.'
```

Open the same sessions in [Desk](docs/desk.md) to review plans,
steer the work, and inspect diffs. A private tailnet can connect your
clients to ev on your workstation or on [remote machines](docs/remote.md),
such as cloud VMs. Connect only machines and clients you trust; a
private network is not itself permission to access a server.

```mermaid
flowchart LR
    Phone[iPhone] --> Tailnet[Private tailnet]
    Desk[Desk on Mac] --> Tailnet
    Tailnet --> Local[ev on workstation]
    Tailnet --> Cloud[ev on Google Cloud VMs]
    Local --> GitHub[GitHub]
    Cloud --> GitHub
```

Return to your assistant for a summary of what shipped and what's
still open. Before archiving a session, save the files you need:

- An existing directory selected with `--cwd` stays in place.
- An EV-created [workspace](docs/workspaces.md) is discarded on archive,
  including files written at its root. The original inputs are untouched.
  Push commits or copy out files you want to keep first.

Archive EV-created workspaces yourself: the assistant's archive action
refuses them. The conversation history remains available.

## Inside an ev machine

The `ev serve` daemon runs sessions on the selected machine. It keeps
session history on disk and runs tools in the session workspace. The
configured model provider performs inference; it doesn't own the
workspace or the session journal.

```mermaid
flowchart LR
    Client[Desk, iPhone, or CLI]
    Model[Model provider]
    subgraph Host[Machine running ev]
        Server[ev serve]
        Runtime[Session runtime]
        Journal[Session journals]
        Tools[Tool runner]
        Workspace[Project workspace]
        Server <--> Runtime
        Runtime --> Journal
        Runtime <--> Tools
        Tools <--> Workspace
    end
    Client <--> Server
    Runtime <--> Model
```

A turn can call the model more than once. For example, the model can
ask ev to run tests before it writes an answer. With the Claude adapter,
Claude Code runs the tool loop; ev mediates its permissions and records
the results.

See [Architecture](docs/architecture.md#trace-one-question) for the
input receipt, journal replay, and live event stream.

## Build locally

Install Git, CMake, a C/C++ compiler and [rustup](https://rustup.rs/).
On macOS, install the Xcode command line tools. Cargo fetches the
pinned Git revision of [ev-ui](https://github.com/cirocosta/ev-ui) over
HTTPS. The checkout also pins the Rust toolchain.

Run these commands at the repository root.

```sh
cargo build --locked -p ev-cli --bin ev
./target/debug/ev version
```

[Run your first session](docs/quickstart.md) on a separate test server
so the development build doesn't replace your usual server.

[Documentation](docs/README.md) | [Architecture](docs/architecture.md) |
[Contributing](CONTRIBUTING.md)
