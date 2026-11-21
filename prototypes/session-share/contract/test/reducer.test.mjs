import assert from "node:assert/strict";
import test from "node:test";
import { decodeFrame } from "../src/protocol.ts";
import { empty, reduce } from "../src/reducer.ts";
import { active, delta, frame, generation, message, remove, snapshot, turn, upsert } from "./fixtures.mjs";

const connect = (attempt = "a", lineage = generation) => ({ type: "connect", attempt, generation: lineage });
const from = (state, wire, attempt = "a") => {
  const result = decodeFrame(JSON.stringify(wire));
  assert.equal(result.ok, true, JSON.stringify(result));
  return reduce(state, { type: "frame", attempt, frame: result.frame });
};
const open = (cursor = "0", rows = [], before = null) =>
  from(reduce(empty(), connect()), snapshot(cursor, rows, before));
const caughtUp = (state, cursor, attempt = "a") => from(state, frame("caught_up", { cursor }), attempt);
const ready = (state, cursor, attempt = "a") => caughtUp(from(state, active(cursor, "0", null), attempt), cursor, attempt);

test("snapshot cut and transactional cursor survive duplicate delivery and portable high IDs", () => {
  const first = "9007199254740992", second = "9007199254740993";
  const start = open(first, [message("m", first, "first")]);
  assert.equal(start.status, "connecting");
  assert.equal(start.cursor, first);
  const change = delta(first, second, upsert(message("n", second, "second")));
  const next = from(start, change);
  assert.equal(next.cursor, second);
  assert.deepEqual(next.rows.map(r => r.id), ["m", "n"]);
  assert.strictEqual(from(next, change), next);
  assert.equal(caughtUp(next, first).reason, "gap");
  assert.equal(ready(next, second).status, "following");
});

test("reconnect keeps durable rows and applied cursor, not live serial or old connection frames", () => {
  let s = from(open("2", [message("old", "1", "tail")]), active("2", "19", { id: "stream", turn: "turn_a", text: "earlier" }));
  const before = s.rows;
  s = reduce(s, connect("b"));
  assert.strictEqual(s.rows, before);
  assert.equal(s.cursor, "2");
  assert.equal(s.active, null);
  const late = delta("2", "3", upsert(message("late", "2", "wrong connection")));
  assert.strictEqual(from(s, late, "a"), s);
  s = from(s, active("2", "1", { id: "stream", turn: "turn_a", text: "🌍 current" }), "b");
  assert.equal(s.active.text, "🌍 current");
  assert.equal(s.cursor, "2");
  assert.equal(caughtUp(s, "2", "b").status, "following");
});

test("a short gap waits without advancing; fills in sequence; timed gap or far future resnapshots", () => {
  const start = open();
  const third = delta("2", "3", upsert(message("m3", "3", "three")));
  const buffered = from(start, third);
  assert.equal(buffered.cursor, "0");
  assert.equal(buffered.pending.size, 1);
  assert.strictEqual(from(buffered, third), buffered);
  assert.equal(from(buffered, delta("2", "3", upsert(message("m3", "3", "conflict")))).reason, "conflict");
  let s = from(buffered, delta("0", "1", upsert(message("m1", "1", "one"))));
  assert.equal(s.cursor, "1");
  s = from(s, delta("1", "2", upsert(message("m2", "2", "two"))));
  assert.equal(s.cursor, "3");
  assert.equal(s.pending.size, 0);
  assert.deepEqual(s.rows.map(r => r.id), ["m1", "m2", "m3"]);
  assert.equal(caughtUp(buffered, "3").reason, "gap");
  assert.equal(reduce(buffered, { type: "gap_timeout", attempt: "a" }).cursor, null);
  assert.equal(from(start, delta("9", "10", upsert(message("far", "9", "far")))).status, "resnapshot");
});


test("caught-up requires an applied baseline at the exact durable replay cut on each attach", () => {
  const start = open("2");
  const missing = caughtUp(start, "2");
  assert.equal(missing.status, "resnapshot");
  assert.equal(missing.reason, "missing_active_baseline");
  assert.equal(missing.cursor, null);
  assert.equal(caughtUp(from(start, active("3", "0", null)), "2").reason, "missing_active_baseline");
  const early = from(start, active("2", "0", null));
  const delta3 = delta("2", "3", upsert(message("answer", "1", "durable")));
  assert.equal(caughtUp(from(early, delta3), "3").reason, "missing_active_baseline");
  const withFutureBaseline = from(start, active("3", "0", null));
  assert.equal(caughtUp(withFutureBaseline, "3").reason, "gap");
  const followed = caughtUp(from(withFutureBaseline, delta3), "3");
  assert.equal(followed.status, "following");
  assert.equal(followed.cursor, "3");
  assert.equal(followed.liveAt, "3");
  assert.equal(followed.active, null);
  const resumed = reduce(followed, connect("b"));
  assert.equal(caughtUp(resumed, "3", "b").reason, "missing_active_baseline");
  assert.equal(ready(resumed, "3", "b").status, "following");
});

test("active snapshots do not advance durability and final or closed turn clears the active row", () => {
  let s = open("3", [turn("running")]);
  const rows = s.rows;
  s = from(s, active("3", "1", { id: "answer", turn: "turn_a", text: "W🌎r" }));
  assert.strictEqual(s.rows, rows);
  assert.equal(s.active.text, "W🌎r");
  assert.equal(s.cursor, "3");
  s = from(s, active("4", "4", { id: "answer", turn: "turn_a", text: "ahead" }));
  assert.equal(s.active.text, "W🌎r");
  s = from(s, delta("3", "4", upsert(message("tool_summary", "2", "unrelated", "1", "system"))));
  assert.equal(s.active.text, "ahead");
  s = from(s, delta("4", "5", upsert(message("answer", "3", "W🌎rld"))));
  assert.equal(s.active, null);
  s = from(s, active("5", "5", { id: "answer", turn: "turn_a", text: "cannot resurrect" }));
  assert.equal(s.active, null);
  s = from(s, active("5", "6", { id: "next", turn: "turn_a", text: "pending" }));
  assert.equal(s.active.text, "pending");
  s = from(s, delta("5", "6", upsert(turn("failed", "2"))));
  assert.equal(s.active, null);
  assert.strictEqual(from(s, active("5", "7", { id: "next", turn: "turn_a", text: "stale cut" })), s);
});

test("pages anchor to requested before and old cut without rolling back newer rows", () => {
  let s = ready(open("4", [message("recent", "6", "current tail")], "older"), "4");
  s = reduce(s, { type: "page_begin", attempt: "a", before: "older" });
  const miss = frame("page", { at: "3", for_before: "older", before: null, rows: [] });
  assert.strictEqual(from(s, miss), s);
  s = from(s, delta("4", "5", upsert(message("changed", "2", "live revision", "2")), remove("gone", "2")));
  s = from(s, frame("page", { at: "4", for_before: "older", before: "next",
    rows: [message("first", "1", "newly loaded"), message("changed", "2", "old version"), message("gone", "3", "no")] }));
  assert.equal(s.cursor, "5");
  assert.equal(s.history.at, "4");
  assert.equal(s.history.before, "next");
  assert.deepEqual(s.rows.map(r => [r.id, r.text]), [
    ["first", "newly loaded"], ["changed", "live revision"], ["recent", "current tail"],
  ]);
  assert.strictEqual(from(s, frame("page", { at: "4", for_before: "older", before: "next", rows: [] })), s);
});

test("a page from an older fetch attempt and a previous generation cannot replace current view", () => {
  let s = ready(open("4", [message("recent", "6", "kept")], "older"), "4");
  s = reduce(s, { type: "page_begin", attempt: "a", before: "older" });
  s = reduce(s, connect("b"));
  const page = frame("page", { at: "4", for_before: "older", before: null, rows: [message("before", "2", "stale")] });
  assert.strictEqual(from(s, page, "a"), s);
  assert.equal(s.history.requested, null);
  s = reduce(s, connect("c", "share_b"));
  assert.equal(s.cursor, null);
  assert.deepEqual(s.rows, []);
  assert.strictEqual(from(s, snapshot("5", [message("wrong", "1", "stale generation")]), "c"), s);
  s = from(s, snapshot("0", [message("new", "1", "correct")], null, "share_b"), "c");
  assert.equal(s.rows[0].id, "new");
});

test("terminal revoke clears in-memory data and unsupported versions fail closed", () => {
  let s = open("4", [message("recent", "6", "private")], "older");
  s = from(s, frame("ended", { reason: "revoked" }));
  assert.equal(s.status, "ended");
  assert.equal(s.cursor, null);
  assert.deepEqual(s.rows, []);
  assert.strictEqual(from(s, snapshot("5", [message("recent", "6", "not shown")])), s);
  assert.strictEqual(reduce(s, connect("retry")), s);
  assert.strictEqual(reduce(s, { ...connect("fresh"), fresh: true }), s);
  const other = reduce(s, connect("b", "share_b"));
  assert.equal(other.status, "connecting");
  assert.strictEqual(reduce(other, connect("stale_retry")), other);
  const connecting = reduce(empty(), connect());
  const denied = reduce(connecting, { type: "invalid_frame", attempt: "a", unsupportedVersion: true });
  assert.equal(denied.status, "incompatible");
  assert.deepEqual(denied.rows, []);
});

test("all permutations of four transactions converge on the same cursor and rows", () => {
  function permutations(items) {
    if (items.length === 0) return [[]];
    return items.flatMap((it, i) => permutations(items.filter((_, j) => i !== j)).map(xs => [it, ...xs]));
  }
  const updates = Array.from({ length: 4 }, (_, i) =>
    delta(String(i), String(i + 1), upsert(message(`m${i}`, String(i), `row ${i}`))));
  for (const order of permutations(updates)) {
    let state = open();
    for (const update of order) state = from(state, update);
    assert.equal(state.cursor, "4");
    assert.deepEqual(state.rows.map(row => row.id), ["m0", "m1", "m2", "m3"]);
    assert.equal(state.pending.size, 0);
  }
});

test("history token cycles and duplicate snapshots do not alter applied data", () => {
  let s = ready(open("4", [message("tail", "4", "original")], "p1"), "4");
  s = reduce(s, { type: "page_begin", attempt: "a", before: "p1" });
  s = from(s, frame("page", { at: "4", for_before: "p1", before: "p2", rows: [message("old", "2", "old")] }));
  s = reduce(s, { type: "page_begin", attempt: "a", before: "p2" });
  const cycle = from(s, frame("page", { at: "4", for_before: "p2", before: "p1", rows: [] }));
  assert.equal(cycle.status, "resnapshot");
  assert.strictEqual(cycle.rows, s.rows);
  const start = open("4", [message("tail", "4", "original")]);
  const dupe = from(start, snapshot("4", [message("tail", "4", "conflicting")]));
  assert.equal(dupe.status, "resnapshot");
  assert.strictEqual(dupe.rows, start.rows);
});
