# ev

ev is a coding agent. The server runs the model and tools and records
each session. Start work in a terminal, disconnect, then read the answer
or continue from Desk or an iPhone.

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
