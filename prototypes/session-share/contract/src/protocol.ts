// Transport-neutral read-only guest DTO. No owner-protocol types are accepted.
export const VERSION = 1;
export const MAX_FRAME_BYTES = 256 * 1024;
export const MAX_TEXT_BYTES = 32 * 1024;

type Brand<Name extends string> = string & { readonly __brand: Name };
export type Sequence = Brand<"Sequence">;
export type Id = Brand<"Id">;
export type PageToken = Brand<"PageToken">;
export type Phase = "running" | "done" | "failed" | "interrupted" | "skipped";

const MAX_SEQUENCE = "18446744073709551615";
export function compareSequence(a: Sequence, b: Sequence): number {
  return a.length === b.length ? (a === b ? 0 : a < b ? -1 : 1) : a.length - b.length;
}

// Do not route uint64 through JS Number (or require a BigInt runtime).
export function nextSequence(value: Sequence): Sequence | null {
  if (value === MAX_SEQUENCE) return null;
  const digits = value.split("");
  for (let i = digits.length - 1; i >= 0; i--) {
    if (digits[i] !== "9") {
      digits[i] = String(Number(digits[i]) + 1);
      return digits.join("") as Sequence;
    }
    digits[i] = "0";
  }
  return ("1" + digits.join("")) as Sequence;
}

export function isSequence(value: unknown): value is Sequence {
  return typeof value === "string" && value.length > 0 && value.length <= MAX_SEQUENCE.length &&
    !/[^0-9]/.test(value) && (value.length === 1 || value[0] !== "0") &&
    (value.length < MAX_SEQUENCE.length || value <= MAX_SEQUENCE);
}

type RowKey = { readonly id: Id; readonly turn: Id; readonly order: Sequence; readonly rev: Sequence };
export type Row =
  | (RowKey & { readonly kind: "message"; readonly role: "human" | "assistant" | "system"; readonly text: string })
  | (RowKey & { readonly kind: "tool"; readonly tool: "shell" | "file" | "search" | "other"; readonly phase: Phase })
  | (RowKey & { readonly kind: "turn"; readonly phase: Phase });

export type Change =
  | { readonly op: "upsert"; readonly row: Row }
  | { readonly op: "remove"; readonly id: Id; readonly rev: Sequence };

export type ActiveText = { readonly turn: Id; readonly id: Id; readonly text: string };
type Envelope = { readonly v: 1; readonly generation: Id };
export type Snapshot = Envelope & {
  readonly type: "snapshot"; readonly cursor: Sequence; readonly rows: readonly Row[];
  readonly before: PageToken | null;
};
export type Delta = Envelope & {
  readonly type: "delta"; readonly cursor: Sequence; readonly after: Sequence;
  readonly changes: readonly Change[];
};
export type Active = Envelope & {
  readonly type: "active"; readonly at: Sequence; readonly serial: Sequence;
  readonly value: ActiveText | null;
};
export type Page = Envelope & {
  readonly type: "page"; readonly at: Sequence; readonly for_before: PageToken;
  readonly before: PageToken | null; readonly rows: readonly Row[];
};
export type Frame = Snapshot | Delta | Active | Page
  | (Envelope & { readonly type: "caught_up"; readonly cursor: Sequence })
  | (Envelope & { readonly type: "ended"; readonly reason: "revoked" | "expired" | "sharing_ended" });

export type DecodeResult =
  | { readonly ok: true; readonly frame: Frame }
  | { readonly ok: false; readonly error: "invalid" | "unsupported_version"; readonly field: string };

class Invalid extends Error {
  readonly field: string;
  constructor(field: string) { super(field); this.field = field; }
}
function fail(field: string): never { throw new Invalid(field); }
function record(value: unknown, field: string): Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return fail(field);
  return value as Record<string, unknown>;
}
function exact(r: Record<string, unknown>, keys: readonly string[], field: string): void {
  const seen = Object.keys(r);
  if (seen.length !== keys.length || seen.some(key => !keys.includes(key))) fail(field);
}
function seq(x: unknown, field: string): Sequence {
  return isSequence(x) ? x : fail(field);
}
function id(x: unknown, field: string): Id {
  return typeof x === "string" && x.length <= 96 && /^[A-Za-z0-9]/.test(x) &&
    !/[^A-Za-z0-9_-]/.test(x) ? x as Id : fail(field);
}
function token(x: unknown, field: string): PageToken {
  return typeof x === "string" && x.length >= 1 && x.length <= 256 &&
    !/[^A-Za-z0-9_-]/.test(x) ? x as PageToken : fail(field);
}
function before(x: unknown, field: string): PageToken | null {
  return x === null ? null : token(x, field);
}
function oneOf<T extends string>(x: unknown, options: readonly T[], field: string): T {
  return typeof x === "string" && options.includes(x as T) ? x as T : fail(field);
}
function array<T>(x: unknown, max: number, field: string, decode: (value: unknown, path: string) => T): T[] {
  if (!Array.isArray(x) || x.length > max) return fail(field);
  return x.map((value, i) => decode(value, `${field}[${i}]`));
}

// A portable UTF-8 budget that does not require TextEncoder in React Native.
// Rejects lone surrogate escapes as well as oversized strings.
function withinBytes(value: string, limit: number): boolean {
  if (value.length > limit) return false;
  let bytes = 0;
  for (let i = 0; i < value.length; i++) {
    const n = value.charCodeAt(i);
    if (n < 0x80) bytes += 1;
    else if (n < 0x800) bytes += 2;
    else if (n >= 0xd800 && n < 0xdc00) {
      const trailing = value.charCodeAt(++i);
      if (!(trailing >= 0xdc00 && trailing < 0xe000)) return false;
      bytes += 4;
    } else if (n >= 0xdc00 && n < 0xe000) return false;
    else bytes += 3;
    if (bytes > limit) return false;
  }
  return true;
}
function text(x: unknown, path: string): string {
  return typeof x === "string" && withinBytes(x, MAX_TEXT_BYTES) ? x : fail(path);
}

const PHASES = ["running", "done", "failed", "interrupted", "skipped"] as const;
const ROW_KEYS = ["id", "turn", "order", "rev", "kind"] as const;
const FRAME_KEYS = ["v", "type", "generation"] as const;

function row(value: unknown, path: string): Row {
  const r = record(value, path);
  const base = {
    id: id(r.id, path + ".id"), turn: id(r.turn, path + ".turn"),
    order: seq(r.order, path + ".order"), rev: seq(r.rev, path + ".rev"),
  };
  switch (r.kind) {
    case "message":
      exact(r, [...ROW_KEYS, "role", "text"], path);
      return { ...base, kind: "message",
        role: oneOf(r.role, ["human", "assistant", "system"], path + ".role"),
        text: text(r.text, path + ".text") };
    case "tool":
      exact(r, [...ROW_KEYS, "tool", "phase"], path);
      return { ...base, kind: "tool", tool: oneOf(r.tool, ["shell", "file", "search", "other"], path + ".tool"),
        phase: oneOf(r.phase, PHASES, path + ".phase") };
    case "turn":
      exact(r, [...ROW_KEYS, "phase"], path);
      return { ...base, kind: "turn", phase: oneOf(r.phase, PHASES, path + ".phase") };
    default: return fail(path + ".kind");
  }
}
function rows(value: unknown): Row[] {
  const result = array(value, 128, "rows", row);
  const ids = new Set<Id>();
  let previous: Sequence | undefined;
  for (const r of result) {
    if (ids.has(r.id) || (previous !== undefined && compareSequence(previous, r.order) >= 0)) fail("rows.order");
    ids.add(r.id);
    previous = r.order;
  }
  return result;
}
function active(value: unknown): ActiveText | null {
  if (value === null) return null;
  const r = record(value, "value");
  exact(r, ["turn", "id", "text"], "value");
  return { turn: id(r.turn, "value.turn"), id: id(r.id, "value.id"), text: text(r.text, "value.text") };
}
function change(value: unknown, path: string): Change {
  const r = record(value, path);
  if (r.op === "upsert") {
    exact(r, ["op", "row"], path);
    return { op: "upsert", row: row(r.row, path + ".row") };
  }
  if (r.op === "remove") {
    exact(r, ["op", "id", "rev"], path);
    return { op: "remove", id: id(r.id, path + ".id"), rev: seq(r.rev, path + ".rev") };
  }
  return fail(path + ".op");
}

export function decodeFrame(raw: string): DecodeResult {
  if (!withinBytes(raw, MAX_FRAME_BYTES)) return { ok: false, error: "invalid", field: "frame_bytes" };
  let value: unknown;
  try { value = JSON.parse(raw); } catch { return { ok: false, error: "invalid", field: "json" }; }
  try {
    const r = record(value, "frame");
    if (typeof r.v !== "number" || !Number.isSafeInteger(r.v)) fail("v");
    if (r.v !== VERSION) return { ok: false, error: "unsupported_version", field: "v" };
    const base = { v: VERSION, generation: id(r.generation, "generation") } as const;
    let frame: Frame;
    switch (r.type) {
      case "snapshot":
        exact(r, [...FRAME_KEYS, "cursor", "rows", "before"], "snapshot");
        frame = { ...base, type: "snapshot", cursor: seq(r.cursor, "cursor"), rows: rows(r.rows), before: before(r.before, "before") };
        break;
      case "delta": {
        exact(r, [...FRAME_KEYS, "after", "cursor", "changes"], "delta");
        const after = seq(r.after, "after"), cursor = seq(r.cursor, "cursor");
        if (nextSequence(after) !== cursor) fail("cursor");
        const changes = array(r.changes, 32, "changes", change);
        const ids = new Set(changes.map(c => c.op === "upsert" ? c.row.id : c.id));
        if (changes.length === 0 || ids.size !== changes.length) fail("changes");
        frame = { ...base, type: "delta", after, cursor, changes };
        break;
      }
      case "active":
        exact(r, [...FRAME_KEYS, "at", "serial", "value"], "active");
        frame = { ...base, type: "active", at: seq(r.at, "at"), serial: seq(r.serial, "serial"), value: active(r.value) };
        break;
      case "page":
        exact(r, [...FRAME_KEYS, "at", "for_before", "before", "rows"], "page");
        frame = { ...base, type: "page", at: seq(r.at, "at"), for_before: token(r.for_before, "for_before"),
          before: before(r.before, "before"), rows: rows(r.rows) };
        if (frame.before === frame.for_before) fail("before");
        break;
      case "caught_up":
        exact(r, [...FRAME_KEYS, "cursor"], "caught_up");
        frame = { ...base, type: "caught_up", cursor: seq(r.cursor, "cursor") };
        break;
      case "ended":
        exact(r, [...FRAME_KEYS, "reason"], "ended");
        frame = { ...base, type: "ended", reason: oneOf(r.reason, ["revoked", "expired", "sharing_ended"], "reason") };
        break;
      default: return fail("type");
    }
    return { ok: true, frame };
  } catch (problem) {
    if (problem instanceof Invalid) return { ok: false, error: "invalid", field: problem.field };
    throw problem;
  }
}
