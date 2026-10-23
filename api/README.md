# ev HTTP API

ev exposes its existing HTTP API to the CLI, native viewer, and external clients.
The [OpenAPI 3.1 document](openapi.yaml) describes all registered operations,
including operations restricted to the local machine. The document uses JSON
syntax, which is also valid YAML.

## Connect to a server

Local clients use the private Unix socket. Its default location is
`~/.local/state/ev/ev.sock`; `EV_STATE` selects another state directory.

```sh
curl --unix-socket "$EV_STATE/ev.sock" http://ev/v1/info
curl --unix-socket "$EV_STATE/ev.sock" \
  -H 'X-Ev-Client: my-integration' http://ev/v1/sessions
```

These examples require `EV_STATE` to name the running server's state directory.
The server returns its API version and optional capabilities through `/v1/info`.
Check compatibility before sending requests that depend on a capability.

Network callers use the configured HTTP(S) endpoint with a bearer token, or a
same-owner Tailscale connection admitted by the server. A remote token does not
allow operations that require the local socket, such as microphone control,
provider credential management, SSH onboarding, or shutdown. `X-Ev-Client` names
a client instance and its session control ownership; it is not authentication.
Each operation states whether that header is required.

Remote listeners currently refuse requests with an `Origin` header. Publishing
the HTTP contract does not enable CORS or browser access to a Unix socket.
Browser integration needs a separate network authentication and origin design.

## Requests, responses, and streams

The contract describes request fields separately from response fields. An omitted
request field may select a default, while the same field is always present in a
response. Defaultable scalar inputs can also accept `null` through the current Go
decoder. Required values receive operation-specific constraints. Stateful checks,
filesystem checks, and normalized text limits still apply on the executing server.

Most successful mutations return HTTP 200 with `{}`. SSH setup creation returns
202. Session listing supports `ETag` and returns 304 without a body when
`If-None-Match` matches. Binary images use their detected image media type.

Errors usually contain `code` and `error`. Read the error code before deciding
whether to retry: losing a response does not establish that the operation failed.
The [streaming contract](streaming.md) defines replay cursors, live frames,
reconnection, and mutation retry rules. Streams use NDJSON rather than SSE.

For Go integrations, use the [standalone SDK](../sdk/go/README.md). Other languages
can use their HTTP libraries or generate clients from OpenAPI. Preserve unsigned
sequence numbers losslessly; values can exceed JavaScript's exact integer range.

## Maintain the contract

Run these commands from the repository root:

```sh
make api
make api-check
make api-validate
```

`make api` regenerates `openapi.yaml` and the wire fixtures from explicit operation
metadata and Go wire types. `make api-check` detects generation drift.
`make api-validate` validates the document and accepted/rejected fixtures using
`uv run api/validate.py`. The script pins `openapi-spec-validator==0.9.0` and
`jsonschema==4.26.0` as development dependencies. Neither is a server dependency.
`make check` includes both contract checks.

Go tests in `internal/apicontract` compare the operation set against server route
registrations and verify encoding, private-field exclusion, and real handler
request behavior. Update operation metadata when changing validation, access,
parameters, statuses, media types, or streaming behavior. A matching route count
alone does not prove a compatible API.
