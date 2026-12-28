# ev

ev is a remote-first coding workspace for your own development machines.
From your iPhone, Desk or a terminal, choose a machine and start a
session with a goal. Work stays on that machine. Come back to the same
conversation from any of the three.

Use a session for a task you can finish and archive. Return to a
machine's assistant for ongoing work across projects. Archiving a
session keeps its history and discards any working copy ev made for it.

<img align="right" width="260" src="docs/images/daily-totals.png"
     alt="An iPhone session with sample payments before and after the fix.">

**Goal → Work → Review → Archive**

## Review a change from your phone

Start a session on a [remote machine](docs/remote.md) named `build`.
Use a project directory on that machine. Keep the session ID that
`--detach` prints.

```sh
ev ask --remote build --cwd /srv/ledger --detach \
    'Fix the daily totals test. Run all tests and show the diff.'
```

On a [paired iPhone](docs/ios.md#pair-a-phone), select that machine and
open the session. Check the diff and test results. Ask "Show the
totals before and after."

## Continue in Desk

On a Mac where [Desk](docs/desk.md) lists the machine, replace `ID`
with the session ID. Press Cmd-Shift-C in the conversation to review
the changed files.

```sh
ev view open ID
```

## Save work before archiving

`ev close --remote build ID` archives the conversation. The directory
above stays in place. If you used `--input` or asked Desk to copy a
repository, **archiving deletes the [working copy](docs/workspaces.md)**.
Push your commits or copy out the files you need first.

## Check an assistant's work

Each machine has an [assistant](docs/assistants.md) you can return
to across projects. After it finishes a turn, read the answer or
inspect the tools it ran.

```sh
ev show --remote build --answer assistant
ev show --remote build --transcript --last 1 assistant
```

## Build locally

Install Git, CMake, a C/C++ compiler and [rustup](https://rustup.rs/).
On macOS, install the Xcode command line tools. Cargo needs Git access
to the private [ev-ui](https://github.com/cirocosta/ev-ui) repository.
The checkout pins the Rust toolchain and the toolkit revision.

Run these commands at the repository root.

```sh
cargo build --locked -p ev-cli --bin ev
./target/debug/ev version
./target/debug/ev lisp run -e '(map x [1 2 3] (* x x))'
```

The last command prints `[1,4,9]`. It runs locally without a model
or server. Use a [separate test server](docs/quickstart.md) for a first
session. A different build can replace an idle server.

[Documentation](docs/README.md) | [Architecture](docs/architecture.md) |
[Contributing](CONTRIBUTING.md)
