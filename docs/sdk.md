# Rust client

`ev-client` provides the shared blocking HTTP client used by the terminal, viewer,
and outbound remote-session operations. `ev-protocol` defines portable requests,
events, provider messages, and folds. Neither crate depends on the server or GUI.

The project is unreleased. Use a checkout dependency while developing an integration:

```toml
[dependencies]
ev-client = { path = "/path/to/ev/crates/ev-client" }
```

Replace `/path/to/ev` with the absolute checkout path. Connect to an existing server:

```rust
use ev_client::{Client, Endpoint, default_socket, new_client_id};

fn main() -> Result<(), ev_client::Error> {
    let client = Client::new(Endpoint::Socket(default_socket()), new_client_id());
    println!("API {}", client.info()?.api);
    for session in client.list()? {
        println!("{} {}", session.id, session.title);
    }
    Ok(())
}
```

The library does not start or replace a server. Explicit HTTP/HTTPS origins can
use `Client::remote(url, bearer_token, client_id)`. It does not follow redirects
or retry an uncertain mutation. Keep a stable client identity when claiming and
controlling a session.

Calls block. Run them on worker threads or an async runtime's blocking pool,
outside UI loops. Event following uses sequence cursors; ephemeral live frames do
not advance the durable cursor. Disconnecting the client leaves session work alive.

Generate the full API reference locally:

```sh
cargo doc -p ev-client -p ev-protocol --no-deps
```

See [HTTP API](http-api.md) for transport semantics and
[Architecture](architecture.md) for execution ownership.
