import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { decodeFrame } from "../src/protocol.ts";
import { empty, reduce } from "../src/reducer.ts";

// Canonical fixture is produced and checked by the Rust projection's own test.
const source = process.env.EV_GUEST_RUST_FIXTURE ??
  new URL("../../../../crates/ev-protocol/tests/fixtures/guest-snapshot-v1.json", import.meta.url);

test("Rust projected snapshot decodes and reduces without owner fixture data", () => {
  const wire = readFileSync(source, "utf8");
  const decoded = decodeFrame(wire);
  assert.equal(decoded.ok, true);
  const { frame } = decoded;
  assert.equal(frame.type, "snapshot");
  const attempt = "rust_fixture";
  const state = reduce(reduce(empty(), { type: "connect", attempt, generation: frame.generation }),
    { type: "frame", attempt, frame });
  assert.equal(state.cursor, "2");
  assert.deepEqual(state.rows.map(row => [row.role, row.text]), [
    ["human", "Approved ♥"], ["assistant", "Visible reply."],
  ]);
  assert.equal(state.history.before, null);
});
