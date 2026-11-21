import { compareSequence, decodeFrame, MAX_FRAME_BYTES } from "../../contract/src/protocol.ts";
import type { Frame, Id, PageToken, Sequence } from "../../contract/src/protocol.ts";

const BASE = "/share/v1/sessions/demo";
const MIME_JSON = "application/json";
const MIME_SSE = "text/event-stream";
const utf8 = () => new TextDecoder("utf-8", { fatal: true });
const LF = 10;
const CR = 13;
const MAX_LINE_BYTES = MAX_FRAME_BYTES + 7; // "data: " plus optional CR.
const MAX_RECORD_LINES = 8; // Fixture records are data-only, or id + data, or a comment.

export type Applied = { readonly generation: Id; readonly cursor: Sequence };
export type HistoryRequest = { readonly generation: Id; readonly at: Sequence; readonly before: PageToken };
export type HistoryResult = "delivered" | "reset" | "retry" | "cancelled";
export type ConnectionStatus = "connecting" | "live" | "offline" | "ended";
export type ConnectionOptions = {
  readonly onFrame: (frame: Frame) => void;
  readonly onStatus?: (status: ConnectionStatus) => void;
  readonly fetch?: typeof fetch;
};
type Attempt = {
  controller: AbortController;
  applied?: Applied;
  history?: AbortController;
  generation?: Id;
  resnapshotted: boolean;
  ended: boolean;
};

function producerFrame(raw: string): Frame {
  const result = decodeFrame(raw);
  if (!result.ok) throw new Error("Invalid guest frame");
  return result.frame;
}

async function fetchResponse(
  fetcher: typeof fetch, path: string, signal: AbortSignal, mime: string,
): Promise<Response | null> {
  const response = await fetcher(BASE + path, {
    method: "GET", credentials: "same-origin", mode: "same-origin", redirect: "error",
    cache: "no-store", signal, headers: { Accept: mime },
  });
  if (signal.aborted) {
    await response.body?.cancel();
    signal.throwIfAborted();
  }
  if (response.status === 409) {
    await response.body?.cancel();
    return null;
  }
  if (response.status !== 200 || !response.body ||
      response.headers.get("content-type")?.split(";", 1)[0].trim().toLowerCase() !== mime) {
    await response.body?.cancel();
    throw new Error("Guest endpoint unavailable");
  }
  return response;
}

function grow(buffer: Uint8Array | undefined, used: number, need: number, max: number): Uint8Array {
  if (buffer && buffer.byteLength >= need) return buffer;
  const next = new Uint8Array(Math.min(max, Math.max(4096, (buffer?.byteLength ?? 0) * 2, need)));
  if (buffer && used) next.set(buffer.subarray(0, used));
  return next;
}

async function readJSON(response: Response): Promise<Frame> {
  const reader = response.body!.getReader();
  let body: Uint8Array | undefined;
  let used = 0;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return producerFrame(utf8().decode(body?.subarray(0, used)));
      const need = used + value.byteLength;
      if (need > MAX_FRAME_BYTES) throw new Error("Guest frame too large");
      body = grow(body, used, need, MAX_FRAME_BYTES);
      body.set(value, used);
      used = need;
    }
  } finally {
    try { await reader.cancel(); }
    finally { reader.releaseLock(); }
  }
}

// Only the local fixture SSE dialect: one JSON data line per frame, optional
// id and comments. Transport ids are deliberately not used for reconnect.
async function readEvents(response: Response, receive: (frame: Frame) => boolean): Promise<void> {
  const reader = response.body!.getReader();
  const decoder = utf8();
  let scratch: Uint8Array | undefined;
  let used = 0;
  let lines = 0;
  let data: string | undefined;

  function finishLine(bytes: Uint8Array): boolean {
    const line = decoder.decode(bytes[bytes.byteLength - 1] === CR ? bytes.subarray(0, -1) : bytes);
    if (line === "") {
      lines = 0;
      if (data === undefined) return true;
      const ready = data;
      data = undefined;
      return receive(producerFrame(ready));
    }
    if (++lines > MAX_RECORD_LINES) throw new Error("Guest SSE record too large");
    if (line.startsWith(":") || line.startsWith("id:")) return true;
    if (!line.startsWith("data:") || data !== undefined) throw new Error("Invalid guest SSE record");
    data = line.slice(line[5] === " " ? 6 : 5);
    return true;
  }

  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return; // Never commit a partial final record.
      for (let pos = 0; pos < value.byteLength;) {
        const next = value.indexOf(LF, pos);
        const end = next === -1 ? value.byteLength : next;
        const count = end - pos;
        if (used + count > MAX_LINE_BYTES) throw new Error("Guest SSE line too large");
        const segment = value.subarray(pos, end);
        if (used === 0 && next !== -1) {
          if (!finishLine(segment)) return;
        } else {
          scratch = grow(scratch, used, used + count, MAX_LINE_BYTES);
          scratch.set(segment, used);
          used += count;
          if (next !== -1) {
            if (!finishLine(scratch.subarray(0, used))) return;
            used = 0;
          }
        }
        pos = end + 1;
      }
    }
  } finally {
    try { await reader.cancel(); }
    finally { reader.releaseLock(); }
  }
}

export function createDemoConnection(options: ConnectionOptions) {
  const fetcher = options.fetch ?? globalThis.fetch.bind(globalThis);
  let current: Attempt | undefined;
  const owned = (attempt: Attempt) => current === attempt && !attempt.controller.signal.aborted;
  const open = (attempt: Attempt) => owned(attempt) && !attempt.ended;
  const status = (attempt: Attempt, value: ConnectionStatus) => {
    if (owned(attempt)) options.onStatus?.(value);
  };

  function deliver(attempt: Attempt, frame: Frame): boolean {
    if (!open(attempt)) return false;
    if (frame.type === "ended") {
      attempt.ended = true;
      attempt.history?.abort();
      attempt.applied = undefined;
    }
    options.onFrame(frame);
    if (frame.type === "ended") {
      status(attempt, "ended");
      if (owned(attempt)) attempt.controller.abort();
    } else if (frame.type === "caught_up" && attempt.applied?.cursor === frame.cursor) {
      // 'live' means replay complete, not merely HTTP headers received.
      status(attempt, "live");
    }
    return open(attempt);
  }

  async function run(attempt: Attempt): Promise<void> {
    const signal = attempt.controller.signal;
    try {
      while (open(attempt)) {
        if (!attempt.applied) {
          const response = await fetchResponse(fetcher, "/snapshot", signal, MIME_JSON);
          if (!response) throw new Error("Guest snapshot unavailable");
          const frame = await readJSON(response);
          if (!open(attempt)) return;
          if (frame.type !== "snapshot" && frame.type !== "ended") throw new Error("Invalid snapshot");
          attempt.generation = frame.generation;
          if (!deliver(attempt, frame)) return;
          if (!attempt.applied) throw new Error("Guest snapshot not applied");
        }

        const { generation, cursor } = attempt.applied;
        const query = new URLSearchParams({ generation, after: cursor });
        const response = await fetchResponse(fetcher, "/events?" + query, signal, MIME_SSE);
        if (!response) {
          if (!open(attempt)) return;
          if (attempt.resnapshotted) throw new Error("Guest cursor still unavailable");
          attempt.resnapshotted = true;
          attempt.history?.abort();
          attempt.applied = undefined;
          attempt.generation = undefined;
          continue;
        }
        await readEvents(response, (frame) => {
          if (!open(attempt)) return false;
          if (frame.generation !== generation || frame.type === "snapshot" || frame.type === "page") {
            throw new Error("Invalid guest stream");
          }
          return deliver(attempt, frame);
        });
        break;
      }
    } catch {
      // No automatic retry loop. A later explicit reconnect supplies the
      // current reducer-applied cursor, never an SSE id or received cursor.
    }
    if (open(attempt)) status(attempt, "offline");
  }

  function start(applied?: Applied, resnapshotted = false): Promise<void> {
    current?.controller.abort();
    current?.history?.abort();
    const attempt: Attempt = { controller: new AbortController(), applied,
      generation: applied?.generation, resnapshotted, ended: false };
    current = attempt;
    status(attempt, "connecting");
    return run(attempt);
  }

  return {
    connect(applied?: Applied): Promise<void> { return start(applied); },
    setApplied(applied: Applied): void {
      const attempt = current;
      if (!attempt || !open(attempt) || attempt.generation !== applied.generation) return;
      if (!attempt.applied || compareSequence(attempt.applied.cursor, applied.cursor) <= 0) {
        attempt.applied = applied;
      }
    },
    async history(request: HistoryRequest): Promise<HistoryResult> {
      const attempt = current;
      if (!attempt || !open(attempt) || request.generation !== attempt.generation) return "cancelled";
      attempt.history?.abort();
      const controller = new AbortController();
      attempt.history = controller;
      const relevant = () => open(attempt) && attempt.history === controller && !controller.signal.aborted;
      try {
        const query = new URLSearchParams(request);
        const response = await fetchResponse(fetcher, "/history?" + query, controller.signal, MIME_JSON);
        if (!relevant()) {
          await response?.body?.cancel();
          return "cancelled";
        }
        if (!response) {
          if (attempt.resnapshotted) return "retry";
          void start(undefined, true);
          return "reset";
        }
        const frame = await readJSON(response);
        if (!relevant()) return "cancelled";
        if (frame.generation !== request.generation || (frame.type !== "ended" &&
            (frame.type !== "page" || frame.at !== request.at || frame.for_before !== request.before))) {
          throw new Error("Invalid guest history response");
        }
        deliver(attempt, frame);
        return "delivered";
      } catch {
        return relevant() ? "retry" : "cancelled";
      } finally {
        if (attempt.history === controller) attempt.history = undefined;
      }
    },
    close(): void {
      const attempt = current;
      current = undefined;
      attempt?.controller.abort();
      attempt?.history?.abort();
    },
  };
}
