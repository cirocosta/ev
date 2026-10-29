# T-102A: Stable owner-domain identity foundation

Implemented locally in `2420360a`, this identity-only batch is not a filesystem
rollout or completion of T-102. The [filesystem contract](filesystem.md) still needs frozen
resource, recovery-key, intent-expiry and metadata/race schemas before durable
file recovery or mutation handlers are enabled.

## Outcome and exclusions

Expose one authenticated installation/account identity through `/v1/info`.
Keep it stable across restart, token rotation and transport changes. Never infer
it from a hostname, endpoint, client header or focused session.

Do not add filesystem routes/capability strings, change session-control policy,
persist file drafts, enable busy-session saves or introduce a new crate in this
batch. Identity presence is not a filesystem permission grant.

## Wire and compatibility

Add shared `OwnerDomain` with `server_id` and `account_id`, each exactly 32
lowercase hexadecimal characters generated from 16 random bytes. Validate
present wire values during deserialization; malformed is not legacy absence.
Use a small opaque ID wrapper only if it prevents invalid construction without
adding a generic identity hierarchy.

The authenticated `/v1/info` response adds `owner_domain`. Keep API version 8:
this is additive. `ev_client::Info` gains a defaulted `Option<OwnerDomain>`.
Old-server absence means identity unavailable; do not fabricate a fallback.
Present null, incomplete or malformed domains fail decoding rather than becoming
absence. Old clients continue ignoring unknown fields. Return no private account facts.

## Private record and lifecycle

Store one `EV_STATE/server-identity.json` record, at most 4 KiB:

```json
{
  "version": 1,
  "server_id": "0123456789abcdef0123456789abcdef",
  "account_id": "fedcba9876543210fedcba9876543210",
  "account_binding": {"uid": 501, "name": "example"}
}
```

This is illustrative data, not a real identity. Bind to the effective OS UID
and the account-database name for that UID, never environment variables or home
path. Refuse differing real/effective UIDs. Resolve the name once at startup
through an existing OS-account facility; a missing/unrepresentable account is
an actionable startup refusal, not a fallback to `USER`. Use targeted UID lookup
(`getpwuid_r` through nix), not a filtered user list. Since nix decodes names
lossily, refuse U+FFFD, including a legitimate name containing that character.

Initialize under the existing exclusive server-state lock, before listeners or
background work start. Pass the loaded domain into app construction; direct
unit-test construction supplies an explicit synthetic domain instead of racing
an unlocked initializer.

Reuse `ev_store::random_id`, `fs::open_file`, `unique_json` and atomic `replace`.
Check the opened descriptor's metadata: owned ordinary single-link file with no
group/other permission bits. The generic store helper alone only rejects other
writers; it does not require privacy. Read from that same validated descriptor
with a 4 KiB bound. Validate version, IDs, duplicate keys and account binding;
reject unknown private-record fields, use an integer UID and exact name comparison.
Only genuine absence creates a record. Decode, permission, mismatch or storage
failure never regenerates it. A dangling symlink is not genuine absence.

Persist before exposing the domain. Failure after rename still aborts startup;
it does not prove publication was rolled back. The next startup reads any
existing record. Reuse store durability coverage; add only narrow failure seams
needed to prove server startup does not serve an unpublished identity.

## Authentication context

Carry an internal authenticated context through `routes::Call`:

- owner domain from server startup, not any request header;
- admission method: trusted Unix, bearer or owner-device.

Construct the Unix context explicitly. Network authentication returns the
context after the existing checks; preserve bearer-first admission, network
Origin refusal and owner-device fallback. Keep route-local access restrictions
and client attribution unchanged. `OPEN` routes still require network admission.
All admitted owner clients share the same domain; this is not per-device or
per-human isolation. Avoid a production auth trait solely for test injection.

## Exact guarantees and limits

The guarantee is stable installation-state identity bound to observable OS
account facts, not globally unique physical-machine or human identity.

- Copying state to matching UID/name facts retains identity; no clone detection.
- UID reuse with a changed name is detected; matching-fact reuse is not.
- Account rename fails closed with a diagnostic; no automatic rebind/migration.
- Home relocation does not change identity. Token rotation changes no IDs.
- Deleting the record is indistinguishable from first initialization and creates
  a new domain. Future recovery records must remain distinguishable, not migrate
  silently. No file recovery or operation records are written in this batch.
- Same-account arbitrary code can modify/delete state; mode 0600 is not a sandbox.

If seamless account rename, copied-state separation or identity migration is
required, stop for a user policy decision rather than inventing that mechanism.

## Implementation and verification

1. Add shared wire type and client compatibility tests.
1. Add bounded private identity loader and refusal/durability tests.
1. Load under state lock and thread explicit authenticated context through calls.
1. Add info/auth integration tests; independently review the stable diff.

Read/write scope: protocol type module/export, client Info/tests, server identity,
startup, dispatch/auth and directly affected fixture constructors. Use an
existing OS-account dependency; any feature/dependency addition needs a concrete
lookup need, not a generic platform framework.

Required local tests: restart stability, independent-state difference, token
rotation, invalid/oversized/duplicate/unknown-version/malformed records, symlink,
hard link, unsafe mode, account mismatch and no rewrite on refusal. Prove absent
legacy identity versus malformed present identity. Test trusted Unix, bearer,
owner-device admission and refusals including Origin, foreign owner, missing
remote address and spoofed client attribution. Reuse the local Tailscale API
fixture seam for owner-device tests; no personal service or remote test.

Assert no `/v1/fs/...` routes or filesystem capability strings are introduced.
Run per-test protocol/client/server checks, formatting, crate boundaries, strict
Clippy and docs gates on this Mac. Record platform gaps, then fetch main and
refresh affected evidence before the next bounded batch.

## Independent critique incorporated

The read-only critique identified UID mismatch, insufficient generic file-mode
checks, unlocked fixture initialization and missing trusted-Unix auth context.
This design makes each explicit. It also preserves the distinction between
legacy absence, malformed identity and filesystem authorization.
