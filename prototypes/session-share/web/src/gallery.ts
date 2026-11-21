import { decodeFrame } from '../../contract/src/protocol.ts'
import { empty, reduce } from '../../contract/src/reducer.ts'
import type { State } from '../../contract/src/reducer.ts'

export const sceneNames = ['batch', 'expanded', 'draft', 'final', 'history', 'ended'] as const
export type Scene = typeof sceneNames[number]
export const sceneLabels: Record<Scene,string> = {
  batch: 'Collapsed tools', expanded: 'Expanded tools', draft: 'Active draft',
  final: 'Final response', history: 'Paused history', ended: 'Share ended',
}
export function parseScene(value: string | null): Scene | null {
  return sceneNames.find(scene => scene === value) ?? null
}

const generation = 'sample-rich-feed'
const attempt = 'sample-rich-viewer'
const cut = '182'
const turn = 'turn_16'
const sample = {
  id: 'sample-answer', turn,
  draft: 'The viewport is still on revision 42.\n\nI’m rerunning the resize check…',
  final: 'The follow-up run passed. A height-only resize reuses the compatible build; width and theme changes still invalidate it.\n\nThe reader stays on the same visible row.',
}
const row = (id: string, order: number, at = turn) => ({id, turn:at, order:String(order), rev:'1'})
const message = (id: string, order: number, role: 'assistant' | 'human' | 'system', text: string, at?: string) =>
  ({...row(id,order,at), kind:'message', role, text})
const tools = [
  {...row('sample-search',30), kind:'tool', tool:'search', phase:'done'},
  {...row('sample-file',40), kind:'tool', tool:'file', phase:'done'},
  {...row('sample-shell',50), kind:'tool', tool:'shell', phase:'failed'},
]
const prompt = message('sample-prompt',20,'human','Verify that Markdown preview stays put during a height-only resize.')
const output = message('sample-output',60,'assistant',
  '```terminal\n$ cargo test -p ev-desk md_preview::keeps_row_on_resize\n' +
  'running 1 test\ntest md_preview::keeps_row_on_resize ... FAILED\n' +
  'expected cursor: row_42 @ −27 px\nactual cursor:   row_45 @ 0 px\n' +
  'test result: FAILED. 0 passed; 1 failed\nelapsed: 0.8s\n```')
const patch = message('sample-diff',70,'assistant',
  'The old viewport key includes height. Keep the width and appearance guard, then clamp against the live viewport.\n\n' +
  '```diff\ncrates/ev-desk/src/md_preview/adopt.rs\n' +
  '-    if asked.geometry != geometry {\n+    if !asked.geometry.compatible_build(geometry) {\n         return;\n     }\n```')
const followup = message('sample-followup',80,'assistant',
  'The first check failed before the fix.\n\nI’ll keep the ordered transcript and run the focused preview tests again.')
const historyNote = message('sample-multiline',100,'assistant',
  'Before reconnect\n  Active row: 42\n  Offset: −27 px\n\nAfter reconnect\n  Active row: 42\n  Offset: −27 px')
const earlier = [
  message('sample-history-context',5,'system','Earlier activity loaded without advancing the live cursor.','turn_15'),
  message('sample-history-request',10,'human','Where does the preview read its current viewport?','turn_15'),
]

function decode(value: object) {
  const result = decodeFrame(JSON.stringify({ v:1, generation, ...value }))
  if (!result.ok) throw new Error('invalid gallery frame: ' + result.field)
  return result.frame
}
function apply(wire: State, message: object) {
  return reduce(wire,{type:'frame',attempt,frame:decode(message)})
}

export function finishGalleryDraft(wire: State) {
  if (wire.active?.id !== sample.id || wire.cursor !== cut) return wire
  return apply(wire,{type:'delta',after:cut,cursor:'183',changes:[{
    op:'upsert',row:message(sample.id,90,'assistant',sample.final),
  }]})
}

export function galleryWire(scene: Scene): State {
  const rows = scene === 'batch' ? [prompt,...tools] :
    scene === 'expanded' ? [prompt,...tools,output,patch] :
    scene === 'history' ? [prompt,...tools,patch,historyNote] : [prompt,...tools,followup]
  const snapshot = decode({type:'snapshot',cursor:cut,rows,before:scene === 'history' ? 'sample_earlier' : null})
  let wire = reduce(empty(),{type:'connect',attempt,generation:snapshot.generation})
  wire = reduce(wire,{type:'frame',attempt,frame:snapshot})
  wire = apply(wire,{type:'active',at:cut,serial:'0',value:null})
  wire = apply(wire,{type:'caught_up',cursor:cut})
  if (scene === 'ended') return apply(wire,{type:'ended',reason:'sharing_ended'})
  if (scene === 'draft' || scene === 'final') {
    wire = apply(wire,{type:'active',at:cut,serial:'1',value:{id:sample.id,turn,text:sample.draft}})
  }
  return scene === 'final' ? finishGalleryDraft(wire) : wire
}

export function galleryEarlier(wire: State) {
  const before = wire.history?.before, at = wire.history?.at
  if (!before || !at || wire.history?.requested || wire.status !== 'following') return wire
  const pending = reduce(wire,{type:'page_begin',attempt,before})
  return apply(pending,{type:'page',at,for_before:before,before:null,rows:earlier})
}
