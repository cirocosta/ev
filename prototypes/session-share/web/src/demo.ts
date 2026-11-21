import { decodeFrame, isSequence, nextSequence } from '../../contract/src/protocol.ts'
import type { Frame, Row, Sequence } from '../../contract/src/protocol.ts'
import { empty, reduce } from '../../contract/src/reducer.ts'
import type { State } from '../../contract/src/reducer.ts'

export const session = {
  title: 'Investigate preview latency',
  project: 'cirocosta/ev',
  branch: 'main',
  scope: '~/src/ev',
  host: 'Avery',
}
const expectedGeneration = 'local-demo'
const seq = (n: number): Sequence => {
  const value = String(n)
  if (!isSequence(value)) throw new Error('noncanonical fixture cursor')
  return value
}
type TextRole = Extract<Row, {kind: 'message'}>['role']
const message = (id: string, order: number, role: TextRole, text: string) =>
  ({ id, order: String(order), rev: '1', turn: 'preview-latency', kind: 'message', role, text })
const tool = (rev: string, phase: 'running' | 'done') =>
  ({ id: 'validation', order: '70', rev, turn: 'preview-latency', kind: 'tool', tool: 'shell', phase })
const base = { v: 1, generation: expectedGeneration }
const earlier = [
  message('context', 5, 'system', 'Workspace projection opened for the Markdown preview audit.'),
  message('scope', 10, 'human', 'Scope this to preview adoption. Keep the file’s revision and reader-state checks intact.'),
]
const initialRows = [
  message('ask', 20, 'human', 'Find what stalls Markdown preview on large files. Separate file fetch, parse, and first paint.'),
  message('plan', 30, 'assistant', 'I’ll collect stage timestamps first, then check whether the UI accepts the document worker’s result.'),
  message('trace', 40, 'assistant', 'The release probe distinguishes the file fetch from the document worker: the second worker post is redundant.\n\n```terminal\n$ cargo test --release -p ev-desk md_preview\nfetch  41 ms    parse  184 ms    first paint  228 ms\nheight-only resize: two complete builds, same revision\n```'),
  message('diff', 50, 'assistant', 'A height-only resize can keep the completed document. This preserves width, scale, and theme checks.\n\n```diff\ncrates/ev-desk/src/md_preview/adopt.rs\n- || asked.geometry != geometry\n+ || !asked.geometry.compatible_build(geometry)\n```'),
  message('plan-tests', 60, 'assistant', 'Next I’ll verify edited Preview and Split against real viewport geometry.'),
  tool('1', 'running'),
] as const
const fixtureUpdates = [
  'The "height only" case now accepts one result. Width, scale, and theme still require a compatible rebuild.',
  'Checks passed for a paused reader, active Find, and a document scrolled to the bottom.',
  'The local run is complete. Next measure the same flow over a remote session.',
] as const
export const initialCursor = seq(182)
export const starterSnapshot = { ...base, type: 'snapshot', cursor: initialCursor, rows: initialRows, before: 'demo-earlier' }
export type EndReason = Extract<Frame, {type: 'ended'}>['reason']

function frame(state: State, attempt: string, value: unknown): State {
  const decoded = decodeFrame(JSON.stringify(value))
  return decoded.ok ? reduce(state, {type: 'frame', attempt, frame: decoded.frame})
    : reduce(state, {type: 'invalid_frame', attempt, unsupportedVersion: decoded.error === 'unsupported_version'})
}

export function beginDemo(attempt: string) {
  // Decode even our own fixture: the UI consumes exactly what a remote
  // transport must deliver. The fixture is not a second/looser DTO.
  const parsed = decodeFrame(JSON.stringify(starterSnapshot))
  if (!parsed.ok) throw new Error('invalid snapshot fixture: ' + parsed.field)
  const connected = reduce(empty(), {type: 'connect', attempt, generation: parsed.frame.generation})
  const snap = reduce(connected, {type: 'frame', attempt, frame: parsed.frame})
  return finishResume(snap, attempt)
}

export function beginResume(state: State, attempt: string) {
  if (state.status === 'ended' || state.generation === null) return state
  return reduce(state, {type: 'connect', attempt, generation: state.generation})
}

export function finishResume(state: State, attempt: string) {
  if (state.attempt !== attempt || state.status !== 'connecting' || state.cursor === null) return state
  const cursor = state.cursor
  const baseline = frame(state, attempt, {...base, type: 'active', at: cursor, serial: '0', value: null})
  return frame(baseline, attempt, {...base, type: 'caught_up', cursor})
}

export function appendDemo(state: State, attempt: string, update: number) {
  const value = fixtureUpdates[update]
  if (!value || state.cursor === null || state.attempt !== attempt) return state
  const after = state.cursor, cursor = nextSequence(after)
  if (cursor === null) return state
  const rows = [message('update-' + update, 80 + update * 10, 'assistant', value)]
  const changes = rows.map(row => ({op: 'upsert', row}))
  return frame(state, attempt, {...base, type: 'delta', after, cursor, changes: update === 0 ? [
    {op: 'upsert', row: tool('2', 'done')}, ...changes,
  ] : changes})
}

export function streamText(state: State, attempt: string, serial: number, update: number, text: string) {
  if (state.cursor === null || state.attempt !== attempt || update >= fixtureUpdates.length) return state
  return frame(state, attempt, {...base, type: 'active', at: state.cursor, serial: seq(serial),
    value: { id: 'update-' + update, turn: 'preview-latency', text }})
}

export function finishShare(state: State, attempt: string, reason: EndReason) {
  return frame(state, attempt, {...base, type: 'ended', reason})
}

export function loadEarlier(state: State) {
  const history = state.history
  if (!history?.before || !state.attempt || !state.generation) return state
  const attempt = state.attempt, before = history.before
  const pending = reduce(state, {type: 'page_begin', attempt, before})
  return frame(pending, attempt, {...base, type: 'page', at: history.at,
    for_before: before, before: null, rows: earlier})
}

export const maxFixtureUpdates = fixtureUpdates.length
