# ev

ev is a coding agent. A server runs the model and tools, so a session
keeps working after you close the terminal, desktop app, or phone that
started it.

## Run a local development build

Install Rust through [rustup](https://rustup.rs), Git, CMake, and a C/C++
compiler. On macOS, install the Xcode command-line tools. Git also needs
read access to the private [ev-ui toolkit](https://github.com/cirocosta/ev-ui);
Cargo fetches the pinned revision automatically.

From this checkout:

```sh
cargo build --locked -p ev-cli --bin ev
./target/debug/ev version
dev=$(mktemp -d /tmp/ev-dev.XXXXXX)
export EV_STATE="$dev/state" EV_HOME="$dev/home"
mkdir -m 700 "$EV_HOME"
printf 'EV_STATE=%s\nEV_HOME=%s\n' "$EV_STATE" "$EV_HOME"
./target/debug/ev serve --tailscale=false
```

The last command starts a foreground server with separate state and
settings. To connect from another terminal, reuse the printed variables
and run this checkout's `./target/debug/ev`. Ctrl-C stops the server.

[Start a session](docs/sessions.md) · [Contribute](CONTRIBUTING.md)
