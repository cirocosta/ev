# Iroh share transport witness

This is a separate Rust workspace. Its only listener addresses are local
IPv4 loopback. The tests do not read a real EV store, expose an owner route,
deploy a relay, or make hosted sharing available.

```sh
cargo test --locked --manifest-path prototypes/session-share/iroh/Cargo.toml
```

The native test makes four real [Iroh 1.5.0] endpoints and joins three
simultaneous independent clients using one invite. Iroh/QUIC authenticates
endpoint keys; the local application invite chooses a particular share.
Protocol selection uses a distinct versioned ALPN. The fixture caps
request length, frame size, admission and stream count, and sends no owner
data. Fixtures use explicit loopback addresses and disable relay and discovery.

```mermaid
flowchart LR
  O[Host with one synthetic share] <-->|Iroh QUIC| N[Native guest]
  O <-->|Iroh QUIC| G[Guest HTTP gateway]
  G -->|Read-only SSE at same origin| W[Browser guest]
```

The compatibility gateway receives exactly three guest operations: snapshot,
events after an applied cursor, and anchored history. It holds one invitation
provided in process, not EV owner credentials. The test exercises one native
guest and three simultaneous HTTP readers of the same Iroh host, frame order,
same bytes, history and stale cursor rejection. Each HTTP stream polls the
Iroh response directly rather than running another buffering task.
The current listener is HTTP on localhost. A production gateway would use
HTTPS and may read projected plaintext. If browser-to-owner cryptographic
privacy is a requirement, Iroh also supports [WASM endpoints via a relay];
an HTTPS/SSE gateway is not this mode and does not provide that property.

Still unproven by this slice: transfer across Internet paths, real EV host
journal capture/publish in the same witness, authentic host invite UI, iOS,
and native browser rendering. Do not substitute synthetic fixture tests for
that acceptance.

[Iroh 1.5.0]: https://github.com/n0-computer/iroh/releases/tag/v1.5.0
[WASM endpoints via a relay]: https://github.com/n0-computer/iroh/blob/v1.5.0/iroh/src/endpoint.rs#L1303-L1322

## Forced relay path

```sh
cargo test --locked --manifest-path prototypes/session-share/iroh/Cargo.toml -p ev-iroh-spike --features relay-witness three_guests_receive_one_reusable_invite_over_verified_local_tls_relay_only
```

This independent test binds the real Iroh relay to local loopback, uses a
fresh TLS certificate trusted explicitly by these test endpoints, removes
direct UDP transports, and asserts the configured relay is the selected
path on both sides. All three distinct Iroh identities reuse the same invite.
This proves the local forced relay path, not NAT traversal across the
Internet or a browser WASM build. The public direct-only spike API is unchanged.

## Actual EV owner journal

The [owner-witness](owner-witness/README.md) runs a fresh real EV session and
checks its projected approved messages through the direct Iroh guest and
HTTP/SSE gateway. Warm-linked Linux evidence: all five source tests passed;
the packaged React bundle received a real post-cut durable row with stable
identity and resumed without displaying it twice. The portable locked
workspace graph was also verified. A clean rebuild of the EV library
dependency closure and native browser layout were not run in this VM.
