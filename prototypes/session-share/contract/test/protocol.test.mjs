import assert from "node:assert/strict";
import test from "node:test";
import { compareSequence, decodeFrame, isSequence, MAX_FRAME_BYTES, nextSequence } from "../src/protocol.ts";
import { frame, message, snapshot } from "./fixtures.mjs";

test("owner payload and omitted or unknown projection fields fail closed", () => {
  const unsafe = [
    { seq: 1, type: "message", message: { role: "tool", text: "private output" } },
    snapshot("0", [{ ...message("r", "1", "hello"), arguments: {} }]),
    snapshot("0", [{ id: "f", turn: "t", order: "1", rev: "1", kind: "tool",
      tool: "actual service identifier", phase: "running" }]),
    snapshot("0", [{ id: "f", turn: "t", order: "1", rev: "1", kind: "tool",
      tool: "file", phase: "done", output: "raw output" }]),
    snapshot("0", [], undefined),
  ];
  for (const [i, value] of unsafe.entries()) {
    if (i === unsafe.length - 1) delete value.before;
    const result = decodeFrame(JSON.stringify(value));
    assert.equal(result.ok, false, JSON.stringify(value));
  }
  assert.deepEqual(decodeFrame(JSON.stringify({ ...snapshot("0", []), v: 2 })),
    { ok: false, error: "unsupported_version", field: "v" });
  assert.equal(decodeFrame("not-json").ok, false);
});

test("JSON decimal order stays exact above JS safe integer and at uint64 limit", () => {
  const n = "9007199254740992";
  const m = "9007199254740993";
  assert.equal(compareSequence(n, m), -1);
  assert.equal(nextSequence(n), m);
  assert.equal(nextSequence("999"), "1000");
  assert.equal(nextSequence("18446744073709551614"), "18446744073709551615");
  assert.equal(nextSequence("18446744073709551615"), null);
  for (const bad of [9007199254740992, "00", "-1", "+1", "1\n", "1e3", "", "18446744073709551616"]) {
    assert.equal(isSequence(bad), false, String(bad));
  }
  assert.equal(decodeFrame(JSON.stringify(snapshot(m, [message("r", m, "ok")]))).ok, true);
  assert.equal(decodeFrame(JSON.stringify(snapshot("0", [message("r\n", "1", "x")]))).ok, false);
});

test("bounded Unicode decoding rejects invalid surrogates and oversized frames", () => {
  assert.equal(decodeFrame(JSON.stringify(snapshot("0", [message("r", "1", "🌎 e\u0301")]))).ok, true);
  const emoji = "🌎";
  assert.equal(decodeFrame(JSON.stringify(snapshot("0", [message("r", "1", emoji.repeat(8192))]))).ok, true);
  assert.equal(decodeFrame(JSON.stringify(snapshot("0", [message("r", "1", emoji.repeat(8193))]))).ok, false);
  assert.equal(decodeFrame(JSON.stringify(snapshot("0", [message("r", "1", "\ud800")]))).ok, false);
  assert.deepEqual(decodeFrame(" ".repeat(MAX_FRAME_BYTES + 1)),
    { ok: false, error: "invalid", field: "frame_bytes" });
});

test("non-contiguous transactions, repeated row identity, and invalid page anchors reject", () => {
  const invalid = [
    frame("delta", { after: "0", cursor: "2", changes: [{ op: "upsert", row: message("x", "2", "") }] }),
    frame("delta", { after: "0", cursor: "1", changes: [] }),
    snapshot("0", [message("x", "2", ""), message("x", "3", "")]),
    snapshot("0", [message("x", "2", ""), message("y", "2", "")]),
    frame("page", { at: "0", for_before: "old", before: "old", rows: [] }),
  ];
  for (const sample of invalid) assert.equal(decodeFrame(JSON.stringify(sample)).ok, false);
});
