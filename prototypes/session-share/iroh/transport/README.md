# EV guest transport: local QUIC spike

This standalone experimental crate uses Iroh 1.5.0, TLS Ring, and a single
loopback-only ALPN. It is not a production invitation or credential system.
Tests route synthetic read-only frames only; there is no EV state, owner API,
public listener, relay, discovery provider, or arbitrary URL forwarding.

```sh
cargo test --locked
```

The endpoint uses Iroh's [minimal
preset](https://github.com/n0-computer/iroh/blob/ea3bbb6ab41fa23816d7f9e3220ab77d444435b2/iroh/src/endpoint/presets.rs)
with wildcard transports removed, an explicit IPv4 loopback bind and no
relay. The invite combines that exact endpoint identity and direct address
with a caller-supplied 32-byte **synthetic** token. It is deliberately not
formatted or logged by the crate. The same invite serves several independent
visitors, not just one redemption. A real deployment needs cryptographically
random capability issuance, expiry/revocation, per-share authorization and
approved disclosure policy; this example does not validate any of those.

One client opens one bidirectional stream per request. Allowed operations are
snapshot, events after an explicit cursor, and history at an explicit anchor.
The request is bounded to 397 bytes including the token; generation and page
token match the shared client grammar. The host responds with a one-byte
status and then zero or more 4-byte big-endian length-prefixed payloads,
with each payload capped at 256 KiB. The caller supplies already-projected
frames; this transport is not their schema validator. Waiting and concurrent
work are bounded (8 host connections, 5-second request/write stages, 120-second
max connection age). Discard a connection when abandoning a partially read
frame. This spike makes no claim about WASM/browser QUIC support, NAT, relay
fallback, WAN performance, or production capacity.
