export const generation = "share_a";
export const message = (id, order, text, rev = "1", role = "assistant") =>
  ({ id, order, rev, turn: "turn_a", kind: "message", role, text });
export const turn = (phase, rev = "1") =>
  ({ id: "turn_row", order: "1", rev, turn: "turn_a", kind: "turn", phase });
export const frame = (type, fields, lineage = generation) =>
  ({ v: 1, type, generation: lineage, ...fields });
export const snapshot = (cursor, rows, before = null, lineage = generation) =>
  frame("snapshot", { cursor, rows, before }, lineage);
export const active = (at, serial, value) => frame("active", { at, serial, value });
export const upsert = row => ({ op: "upsert", row });
export const remove = (id, rev) => ({ op: "remove", id, rev });
export const delta = (after, cursor, ...changes) => frame("delta", { after, cursor, changes });
