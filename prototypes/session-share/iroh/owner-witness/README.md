# One actual EV session over Iroh (local-only witness)

This is an integration test, not a guest product or daemon feature. It creates a fresh temp EV owner session, drives it through the actual Session API with a deterministic local provider (no network model, no user credentials), and hands only explicitly approved original prompt text and approved exact assistant text to a loopback native Iroh guest and HTTP/SSE gateway. The test inserts a real owner message after the capture cut and checks that it reaches the guest, can be replayed under its stable guest ID, and is not sent again at the applied cursor. The owner HTTP API is not served.

From the EV checkout root:

```sh
cargo test --locked --manifest-path prototypes/session-share/iroh/Cargo.toml -p ev-iroh-owner-witness -- --nocapture
```

To also test the packaged React UI in Happy DOM with real gateway HTTP/SSE (no layout or native browser evidence):

```sh
(cd prototypes/session-share/web && npm ci && npm run build)
EV_GUEST_BROWSER_DIST="$PWD/prototypes/session-share/web/dist" \
EV_GUEST_BROWSER_SCRIPT="$PWD/prototypes/session-share/iroh/owner-witness/connected-react.mjs" \
  cargo test --locked --manifest-path prototypes/session-share/iroh/Cargo.toml \
  -p ev-iroh-owner-witness -- --nocapture
```

No owner routes, production session grant, external bind/relay/NAT path, browser-compiled Iroh, or production history index is included. Projecting from zero per request is a bounded integration-fixture convenience, not a product scalability design.
