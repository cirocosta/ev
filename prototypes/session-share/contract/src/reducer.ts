// Pure state transitions shared by browser and React Native. Transport owns
// requests, retries, persistence, and timer creation; this module owns the
// applied cursor, projected rows and reconnect/page acceptance.
import { compareSequence, nextSequence } from "./protocol.ts";
import type { Active, ActiveText, Change, Delta, Frame, Id, PageToken, Row, Sequence } from "./protocol.ts";

export const REORDER_WINDOW = 8;
const MAX_RETAINED_ROWS = 2048;
const MAX_TOMBSTONES = 2048;
const MAX_HISTORY_PAGES = 64;

type Status = "idle" | "connecting" | "following" | "resnapshot" | "ended" | "incompatible";
type ResetReason = "missing_snapshot" | "missing_active_baseline" | "gap" | "conflict" | "retention" | "invalid_frame";
export type State = {
  readonly status: Status;
  readonly attempt: string | null;
  readonly generation: Id | null;
  readonly lastEndedGeneration: Id | null;
  readonly cursor: Sequence | null; // the last durable transaction actually applied
  readonly rows: readonly Row[];
  readonly active: ActiveText | null;
  readonly history: { readonly at: Sequence; readonly before: PageToken | null; readonly requested: PageToken | null; readonly fetched: ReadonlySet<PageToken> } | null;
  readonly reason: ResetReason | "revoked" | "expired" | "sharing_ended" | null;
  readonly pending: ReadonlyMap<Sequence, Delta>;
  readonly liveSerial: Sequence | null;
  readonly liveAt: Sequence | null; // the most recent active sample actually applied
  readonly snapshotted: boolean;
  readonly pendingActive: Active | null;
  readonly byId: ReadonlyMap<Id, Row>;
  readonly endedTurns: ReadonlySet<Id>;
  readonly deleted: ReadonlyMap<Id, Sequence>;
};

export type Action =
  | { readonly type: "connect"; readonly attempt: string; readonly generation: Id; readonly fresh?: boolean }
  | { readonly type: "frame"; readonly attempt: string; readonly frame: Frame }
  | { readonly type: "invalid_frame"; readonly attempt: string; readonly unsupportedVersion?: boolean }
  | { readonly type: "gap_timeout"; readonly attempt: string }
  | { readonly type: "page_begin"; readonly attempt: string; readonly before: PageToken }
  | { readonly type: "page_failed"; readonly attempt: string; readonly before: PageToken };

export function empty(): State {
  return {
    status: "idle", attempt: null, generation: null, lastEndedGeneration: null, cursor: null, rows: [], active: null, history: null,
    reason: null, pending: new Map(), liveSerial: null, liveAt: null, pendingActive: null, snapshotted: false, byId: new Map(),
    endedTurns: new Set(), deleted: new Map(),
  };
}

function reset(state: State, reason: ResetReason): State {
  // Leave the last good view available with a reconnect banner, but do
  // not advertise its cursor after a reset. A fresh connect clears it.
  return { ...state, status: "resnapshot", cursor: null, reason, pending: new Map(), active: null,
    pendingActive: null, liveSerial: null, liveAt: null, history: null };
}
function sameRow(a: Row, b: Row): boolean {
  // The decoder constructs fixed key ordering without unknown fields.
  return JSON.stringify(a) === JSON.stringify(b);
}
function distanceOK(base: Sequence, target: Sequence): boolean {
  let after: Sequence | null = base;
  for (let i = 0; i <= REORDER_WINDOW && after !== null; i++) {
    if (after === target) return true;
    after = nextSequence(after);
  }
  return false;
}

function renderable(state: State, value: ActiveText | null): ActiveText | null {
  return value !== null && !state.byId.has(value.id) && !state.deleted.has(value.id) &&
    !state.endedTurns.has(value.turn) ? value : null;
}

type Index = Pick<State, "rows" | "byId" | "endedTurns">;
function index(byId: ReadonlyMap<Id, Row>): Index | null {
  const rows = [...byId.values()].sort((a, b) => compareSequence(a.order, b.order));
  const orders = new Set<Sequence>();
  const endedTurns = new Set<Id>();
  for (const row of rows) {
    if (orders.has(row.order)) return null;
    orders.add(row.order);
    if (row.kind === "turn" && row.phase !== "running") endedTurns.add(row.turn);
  }
  return { rows, byId, endedTurns };
}

type Patches = Index & { readonly deleted: ReadonlyMap<Id, Sequence> };
type PatchResult = { readonly data: Patches } | { readonly reason: "conflict" | "retention" };
function patch(state: State, changes: readonly Change[]): PatchResult {
  let rows: Map<Id, Row> | undefined;
  let removed: Map<Id, Sequence> | undefined;
  for (const change of changes) {
    const id = change.op === "upsert" ? change.row.id : change.id;
    const rev = change.op === "upsert" ? change.row.rev : change.rev;
    const current = (rows ?? state.byId).get(id);
    const tombstone = (removed ?? state.deleted).get(id);
    if (tombstone !== undefined) {
      if (compareSequence(rev, tombstone) < 0 || (rev === tombstone && change.op === "remove")) continue;
      return { reason: "conflict" }; // IDs are not reused within a generation
    }
    if (current && compareSequence(rev, current.rev) < 0) continue;
    if (change.op === "remove") {
      if (current?.rev === rev) return { reason: "conflict" };
      if (current) (rows ??= new Map(state.byId)).delete(id);
      (removed ??= new Map(state.deleted)).set(id, rev);
      continue;
    }
    if (current) {
      if (current.order !== change.row.order || current.turn !== change.row.turn || current.kind !== change.row.kind) {
        return { reason: "conflict" };
      }
      if (current.rev === rev) {
        if (!sameRow(current, change.row)) return { reason: "conflict" };
        continue;
      }
    }
    (rows ??= new Map(state.byId)).set(id, change.row);
  }
  if ((rows?.size ?? state.byId.size) > MAX_RETAINED_ROWS ||
      (removed?.size ?? state.deleted.size) > MAX_TOMBSTONES) return { reason: "retention" };
  const updated = rows ? index(rows) : { rows: state.rows, byId: state.byId, endedTurns: state.endedTurns };
  return updated ? { data: { ...updated, deleted: removed ?? state.deleted } } : { reason: "conflict" };
}
function withCursor(state: State, delta: Delta): State {
  const result = patch(state, delta.changes);
  if ("reason" in result) return reset(state, result.reason);
  const next = { ...state, ...result.data, cursor: delta.cursor };
  const active = next.pendingActive;
  if (active === null || compareSequence(active.at, delta.cursor) > 0) {
    return { ...next, active: renderable(next, next.active) };
  }
  return { ...next, pendingActive: null, liveAt: active.at === delta.cursor ? active.at : next.liveAt,
    active: renderable(next, active.at === delta.cursor ? active.value : next.active) };
}

function durable(state: State, delta: Delta): State {
  if (state.cursor === null) return reset(state, "missing_snapshot");
  if (compareSequence(delta.cursor, state.cursor) <= 0) return state;
  if (delta.after !== state.cursor) {
    if (!distanceOK(state.cursor, delta.after)) return reset(state, "gap");
    const old = state.pending.get(delta.cursor);
    if (old) return JSON.stringify(old) === JSON.stringify(delta) ? state : reset(state, "conflict");
    if (state.pending.size >= REORDER_WINDOW) return reset(state, "gap");
    const pending = new Map(state.pending);
    pending.set(delta.cursor, delta);
    return { ...state, pending };
  }
  let sharing = withCursor(state, delta);
  while (sharing.cursor !== null && sharing.pending.size) {
    const next = nextSequence(sharing.cursor);
    const buffered = next && sharing.pending.get(next);
    if (!buffered) break;
    const pending = new Map(sharing.pending);
    pending.delete(buffered.cursor);
    sharing = withCursor({ ...sharing, pending }, buffered);
  }
  return sharing;
}

function apply(state: State, frame: Frame): State {
  if (state.generation !== frame.generation) return state;
  if (frame.type === "ended") {
    if (state.status === "ended") return state;
    return { ...empty(), attempt: state.attempt, generation: frame.generation,
      lastEndedGeneration: frame.generation, status: "ended", reason: frame.reason };
  }
  if (state.status !== "connecting" && state.status !== "following") return state;
  switch (frame.type) {
    case "snapshot": {
      if (state.snapshotted || state.status !== "connecting" ||
          (state.cursor !== null && compareSequence(frame.cursor, state.cursor) < 0)) return reset(state, "conflict");
      const data = index(new Map(frame.rows.map(row => [row.id, row])));
      if (!data) return reset(state, "conflict");
      return { ...state, ...data, cursor: frame.cursor, deleted: new Map(), pending: new Map(),
        active: null, pendingActive: null, liveSerial: null, liveAt: null, snapshotted: true,
        history: { at: frame.cursor, before: frame.before, requested: null, fetched: new Set() } };
    }
    case "delta":
      return durable(state, frame);
    case "caught_up":
      if (state.cursor === null) return reset(state, "missing_snapshot");
      if (state.status === "following") return state;
      if (frame.cursor !== state.cursor) return reset(state, "gap");
      if (state.liveAt !== frame.cursor) return reset(state, "missing_active_baseline");
      return { ...state, status: "following" };
    case "active": {
      if (state.cursor === null) return state;
      const relation = compareSequence(frame.at, state.cursor);
      if (relation < 0 || (state.liveSerial !== null && compareSequence(frame.serial, state.liveSerial) <= 0)) return state;
      if (relation === 0) return { ...state, liveSerial: frame.serial, liveAt: frame.at, pendingActive: null,
        active: renderable(state, frame.value) };
      if (!distanceOK(state.cursor, frame.at)) return reset(state, "gap");
      return { ...state, liveSerial: frame.serial, pendingActive: frame };
    }
    case "page": {
      const h = state.history;
      if (!h || h.at !== frame.at || h.requested !== frame.for_before) return state;
      // A page is at the earlier snapshot cut. A later edit or delete
      // already applied to its row must never be overwritten/resurrected.
      const changes = frame.rows.filter(row => !state.deleted.has(row.id))
        .map((row): Change => ({ op: "upsert", row }));
      const fetched = new Set(h.fetched).add(frame.for_before);
      if (frame.before !== null && fetched.has(frame.before)) return reset(state, "conflict");
      const result = patch(state, changes);
      if ("reason" in result) return reset(state, result.reason);
      return { ...state, ...result.data, history: { at: h.at,
        before: fetched.size < MAX_HISTORY_PAGES ? frame.before : null, requested: null, fetched } };
    }
  }
}

export function reduce(state: State, action: Action): State {
  if (action.type === "connect") {
    // Fence immediate stale retries across the next distinct selection without
    // retaining an unbounded registry. The transport still owns grant validation
    // and must retire retries when their selection or mount is superseded.
    if (state.attempt === action.attempt || state.lastEndedGeneration === action.generation) return state;
    const previous = !action.fresh && state.generation === action.generation && state.cursor !== null ? state : empty();
    return { ...previous, status: "connecting", attempt: action.attempt, generation: action.generation,
      lastEndedGeneration: state.lastEndedGeneration, reason: null, pending: new Map(), active: null, liveSerial: null, liveAt: null, pendingActive: null, snapshotted: false,
      history: previous.history ? { ...previous.history, requested: null } : null };
  }
  if (state.attempt !== action.attempt) return state;
  switch (action.type) {
    case "frame":
      return apply(state, action.frame);
    case "invalid_frame":
      if (state.status !== "connecting" && state.status !== "following") return state;
      return action.unsupportedVersion ? { ...empty(), attempt: state.attempt, generation: state.generation,
        lastEndedGeneration: state.lastEndedGeneration, status: "incompatible" } : reset(state, "invalid_frame");
    case "gap_timeout":
      return state.pending.size || state.pendingActive ? reset(state, "gap") : state;
    case "page_begin": {
      const h = state.history;
      if (!h || h.before !== action.before || h.requested !== null || state.status !== "following") return state;
      return { ...state, history: { ...h, requested: action.before } };
    }
    case "page_failed":
      return state.history?.requested === action.before
        ? { ...state, history: { ...state.history, requested: null } } : state;
  }
}
