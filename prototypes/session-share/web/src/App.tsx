import { ArrowDown, ChevronDown, ChevronRight } from './icons.tsx'
import { memo, useMemo, useEffect, useLayoutEffect, useReducer, useRef, useState } from 'react'
import { Button } from './ui/button.tsx'
import { CopyExcerpt } from './CopyExcerpt.tsx'
import { appendDemo, beginDemo, beginResume, finishResume, finishShare, loadEarlier, maxFixtureUpdates, session, streamText } from './demo.ts'
import { finishGalleryDraft, galleryEarlier, galleryWire, parseScene, sceneLabels, sceneNames } from './gallery.ts'
import type { Scene } from './gallery.ts'
import { compensatePrepend, firstLoadedRow, readBookmark, restoreBookmark } from './bookmark.ts'
import type { Bookmark } from './bookmark.ts'
import type { EndReason } from './demo.ts'
import type { Row } from '../../contract/src/protocol.ts'
import { empty } from '../../contract/src/reducer.ts'
import { useLoopback } from './useLoopback.ts'
import type { ConnectionStatus } from './network.ts'
import type { State } from '../../contract/src/reducer.ts'

type Model = { view: 'invite' | 'viewer'; wire: State; epoch: number; update: number; serial: number }
type Action =
  | { type: 'watch' | 'leave' | 'append' | 'disconnect' | 'excerpt' | 'history' | 'reset' }
  | { type: 'resume'; attempt: string }
  | { type: 'end'; reason: EndReason }
const initial = (): Model => ({ view: 'invite', wire: empty(), epoch: 0, update: 0, serial: 0 })

function model(state: Model, action: Action): Model {
  const wire = state.wire
  switch (action.type) {
    case 'watch': {
      if (wire.status === 'ended' || state.view !== 'invite') return state
      const epoch = state.epoch + 1
      return { ...initial(), epoch, view: 'viewer', wire: beginDemo('attempt-' + epoch) }
    }
    case 'reset': return { ...initial(), epoch: state.epoch + 1 }
    case 'leave': return { ...state, view: 'invite', wire: wire.status === 'ended' ? wire : empty() }
    case 'history': return { ...state, wire: loadEarlier(wire) }
    case 'disconnect': {
      if (wire.status !== 'following') return state
      const epoch = state.epoch + 1
      return { ...state, epoch, wire: beginResume(wire, 'attempt-' + epoch) }
    }
    case 'resume': {
      if (wire.status !== 'connecting' || wire.attempt !== action.attempt) return state
      const next = appendDemo(wire, action.attempt, state.update)
      return { ...state, wire: finishResume(next, action.attempt), update: state.update + Number(next !== wire) }
    }
    case 'append': {
      if (wire.status !== 'following' || !wire.attempt) return state
      const next = appendDemo(wire, wire.attempt, state.update)
      return { ...state, wire: next, update: state.update + Number(next !== wire) }
    }
    case 'excerpt': {
      if (wire.status !== 'following' || !wire.attempt) return state
      const serial = state.serial + 1
      return { ...state, serial, wire: streamText(wire, wire.attempt, serial, state.update,
        ['Checking the next paint after adoption…', 'Checking the next paint after adoption… The viewport height is current.'][(serial - 1) % 2]) }
    }
    case 'end': {
      if (!wire.attempt || wire.status === 'ended') return state
      return { ...state, wire: finishShare(wire, wire.attempt, action.reason) }
    }
  }
}

type StreamStatus = 'Live' | 'Connecting' | 'Reconnecting' | 'Offline' | 'Ended'

function SessionBar({status, title}: {status?: StreamStatus; title?: React.RefObject<HTMLHeadingElement | null>}) {
  return <header className="session-bar">
    {status && title
      ? <h1 ref={title} id="session-title" tabIndex={-1}>{session.title}</h1>
      : <span className={status ? 'session-name' : 'wordmark'}>{status ? session.title : 'EV'}</span>}
    {status && <div className="session-status"><span role="status">{status === 'Live' && <i aria-hidden="true"/>}{status}</span>
      <span>Read only</span></div>}
  </header>
}

function Invite({ended, loopback = false, onWatch}: {ended: boolean; loopback?: boolean; onWatch: () => void}) {
  return <><SessionBar/>
    <main className="gate" aria-labelledby="invite-title">
      <div className="gate-inner">
        <h1 id="invite-title">{session.title}</h1>
        <p>{ended ? 'This invite is no longer active.' : session.host + ' shared one EV session with you.'}</p>
        <p className="gate-project">{session.project} <span>/</span> {session.branch}</p>
        <Button onClick={onWatch} className="ev-control ink" disabled={ended}>
          {ended ? 'Invite ended' : 'Watch session'}
        </Button>
        <p className="gate-note">{ended ? 'Ask the host for a new invite.' : 'Read only. No account required.'}</p>
        <span className="sr-only">{loopback ? 'Synthetic localhost stream.' : 'Local demonstration. No network connection.'}</span>
      </div>
    </main></>
}

const endTitle: Record<EndReason,string> = {
  sharing_ended: 'Sharing ended',
  revoked: 'Access was removed',
  expired: 'This link has expired',
}
function Ended({reason, onLeave}: {reason: EndReason; onLeave: () => void}) {
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => { heading.current?.focus() }, [])
  return <><SessionBar status="Ended"/>
    <main className="gate terminal-gate" aria-labelledby="ended-title">
      <div className="gate-inner">
        <h1 tabIndex={-1} ref={heading} id="ended-title">{endTitle[reason]}</h1>
        <p>{reason === 'sharing_ended' ? session.host + ' ended access to this session.' : 'Ask ' + session.host + ' for a new link to watch again.'}</p>
        <Button variant="secondary" className="ev-control" onClick={onLeave}>Back to invite</Button>
      </div>
    </main></>
}

function RenderText({text, expanded}: {text: string; expanded?: boolean}) {
  // Only the demo's two fenced excerpt types; raw text never becomes HTML.
  const blocks = text.split(/\n\n(?=```(?:terminal|diff)\n)/)
  return <div className="message-copy">{blocks.map((block, index) => {
    const fence = /^```(terminal|diff)\n([\s\S]*)\n```$/.exec(block)
    if (!fence) return <p key={index}>{block}</p>
    const diff = fence[1] === 'diff'
    const lines = fence[2].split('\n')
    const body = <div className="code-pane">
      <div className="code-caption"><span>{diff ? lines.shift() : 'Terminal excerpt'}</span><CopyExcerpt text={fence[2]} kind={diff ? 'diff' : 'terminal'}/></div>
      <pre tabIndex={0} aria-label={diff ? 'Read-only diff excerpt' : 'Read-only terminal excerpt'}>{lines.map((line, i) =>
        <span key={i} className={diff ? line[0] === '+' ? 'added' : line[0] === '-' ? 'removed' : undefined : undefined}>{line}{i + 1 < lines.length ? '\n' : ''}</span>
      )}</pre>
    </div>
    return diff ? <div key={index}>{body}</div> : <details className="command" key={index} open={expanded || undefined}>
      <summary><ChevronRight aria-hidden="true"/><span>Ran command</span><code>{lines[0]?.replace(/^\$ /, '')}</code>
        {/^elapsed: (\d+(?:\.\d+)?s)$/.exec(lines.at(-1) ?? '')?.[1] &&
          <span className="command-time">{lines.at(-1)?.slice(9)}</span>}</summary>
      {body}
    </details>
  })}</div>
}

const toolLabels = {
  shell: ['Running command', 'Ran command'], file: ['Reading file', 'Read file'], search: ['Searching', 'Searched'],
  other: ['Running tool', 'Ran tool'],
} as const
const phase: Record<Extract<Row,{kind: 'tool'}>['phase'],string> = {
  running: 'Running', done: 'Completed', failed: 'Failed', interrupted: 'Interrupted', skipped: 'Skipped',
}
const sampleTimes: Record<string, string> = {turn_14: '10:42', turn_15: '10:43'}
function TurnDivider({row}: {row: Row}) {
  const number = /^turn_(\d{1,4})$/.exec(row.turn)?.[1]
  return <header className="turn-divider">
    <ChevronDown aria-hidden="true"/><span>Turn{number && ' ' + number}</span>
    {sampleTimes[row.turn] && <time>{sampleTimes[row.turn]}</time>}
    <i aria-hidden="true"/>
    {row.kind === 'message' && row.role === 'human' && <span className="turn-kind">Prompt</span>}
  </header>
}

type ToolRow = Extract<Row,{kind:'tool'}>
function toolLabel(row: ToolRow): string {
  return row.phase === 'running' && row.id === 'validation' ? 'Running tests' :
    row.phase === 'running' || row.phase === 'done' ? toolLabels[row.tool][Number(row.phase === 'done')] : phase[row.phase]
}

const SessionRow = memo(function SessionRow({row, startsTurn, batch, expanded}: {
  row: Row; startsTurn: boolean; batch?: readonly ToolRow[]; expanded?: boolean;
}) {
  const divider = startsTurn && <TurnDivider row={row}/>
  if (row.kind === 'tool' && batch) {
    const failures = batch.filter(tool => tool.phase === 'failed').length
    const running = batch.filter(tool => tool.phase === 'running').length
    return <li data-row={row.id} className="timeline-row">{divider}
      <details className="tool-batch" open={expanded || undefined}>
        <summary><ChevronRight aria-hidden="true"/><span>{batch.length} tool actions</span>
          {failures > 0 && <span className="tool-failed">{failures} failed</span>}
          {running > 0 && <span className="tool-running">{running} running</span>}
        </summary>
        <ul className="tool-outcomes">{batch.map(tool => <li key={tool.id} data-tool-id={tool.id}>
          <span>{({shell:'Command',file:'File',search:'Search',other:'Other'})[tool.tool]}</span>
          <span className={tool.phase === 'failed' ? 'tool-failed' : undefined}>{phase[tool.phase]}</span>
        </li>)}</ul>
      </details>
    </li>
  }
  if (row.kind === 'tool') return <li data-row={row.id} className="timeline-row">{divider}
    <div className="tool-line"><span>{toolLabel(row)}</span></div>
  </li>
  if (row.kind === 'turn') return <li data-row={row.id} className="timeline-row">{divider}
    <p className="turn-progress">{row.id === 'turn14-done' ? 'Worked for 8.5s' : phase[row.phase]}</p>
  </li>
  const host = row.role === 'human'
  return <li data-row={row.id} className="timeline-row">{divider}
    <article className={host ? 'prompt' : row.role === 'system' ? 'system-copy' : 'response'}
      aria-label={host ? session.host : row.role === 'assistant' ? 'EV agent' : 'Session'}>
      <RenderText text={row.text} expanded={expanded}/>
    </article>
  </li>
})

const HISTORY_RECOVERY_PAGES = 2
type ReaderRecovery = {
  bookmark: Bookmark; pages: number; pending: boolean; failed: boolean; scroll: number; first: Bookmark | null
}
function readerMoved(view: HTMLElement, recovery: ReaderRecovery): boolean {
  const expected = Math.min(recovery.scroll, Math.max(0, view.scrollHeight - view.clientHeight))
  return Math.abs(view.scrollTop - expected) > 1
}

type ViewerProps = {
  wire: State
  onEarlier: () => void | Promise<boolean>
  onRetry: (attempt: string) => void
  connection?: ConnectionStatus
  snapshotRevision?: number
  initiallyPaused?: boolean
  expandExcerpts?: boolean
}
function Viewer({wire, onEarlier, onRetry, connection, snapshotRevision = 0, initiallyPaused = false, expandExcerpts = false}: ViewerProps) {
  const viewport = useRef<HTMLDivElement>(null)
  const title = useRef<HTMLHeadingElement>(null)
  const [following, setFollowing] = useState(!initiallyPaused)
  const seenSnapshot = useRef(snapshotRevision)
  const seenBefore = useRef(wire.history?.before)
  const reading = useRef<Bookmark | null>(null)
  const recovering = useRef<ReaderRecovery | null>(null)
  const [placeNotice, setPlaceNotice] = useState<'looking' | 'unavailable' | null>(null)
  const [recheck, checkPlace] = useReducer((n: number) => n + 1, 0)
  const target = useRef<{ before: string; row: string | null; relative: number; priorScroll: number; priorHeight: number } | null>(null)
  const reconnecting = connection === undefined
    ? wire.status === 'connecting' || wire.status === 'resnapshot'
    : connection !== 'live'
  const bootstrapping = wire.rows.length === 0 && reconnecting
  const networkLabel = connection === 'offline' ? 'Offline' : bootstrapping ? 'Connecting' :
    reconnecting ? 'Reconnecting' : 'Live'
  const transcript = useMemo(() => {
    const rendered = []
    for (let index = 0; index < wire.rows.length;) {
      const row = wire.rows[index]
      const startsTurn = index === 0 || wire.rows[index - 1].turn !== row.turn
      const batch: ToolRow[] = []
      let end = index + 1
      if (row.kind === 'tool') {
        batch.push(row)
        for (; end < wire.rows.length; end++) {
          const next = wire.rows[end]
          if (next.kind !== 'tool' || next.turn !== row.turn) break
          batch.push(next)
        }
      }
      rendered.push(<SessionRow key={row.id} row={row} startsTurn={startsTurn}
        batch={batch.length > 1 ? batch : undefined} expanded={expandExcerpts}/>)
      index = end
    }
    return rendered
  }, [wire.rows, expandExcerpts])

  function tail() {
    const view = viewport.current
    if (view) view.scrollTop = Math.max(0, view.scrollHeight - view.clientHeight)
  }
  function stopLooking() {
    recovering.current = null
    setPlaceNotice(null)
    if (viewport.current) reading.current = readBookmark(viewport.current)
  }
  function followLatest() {
    stopLooking()
    target.current = null
    setFollowing(true)
    tail()
  }
  function pauseReading() {
    setFollowing(false)
    if (viewport.current && !recovering.current) reading.current = readBookmark(viewport.current)
  }

  useEffect(() => {
    title.current?.focus()
    return () => { recovering.current = null }
  }, [])
  useLayoutEffect(() => {
    const view = viewport.current
    if (!view) return
    function useEarliest(feed: HTMLElement) {
      recovering.current = null
      setPlaceNotice('unavailable')
      feed.scrollTop = 0
    }
    const previousBefore = seenBefore.current
    seenBefore.current = wire.history?.before
    const replaced = seenSnapshot.current !== snapshotRevision
    // The key on Viewer guarantees this is a same-generation replacement.
    // The old DOM may already be gone, so use the last paused visible row.
    if (replaced) {
      seenSnapshot.current = snapshotRevision
      target.current = null
      if (!following) {
        const previous = recovering.current
        const bookmark = previous?.bookmark ?? reading.current
        recovering.current = bookmark ? {
          bookmark, pages:previous?.pages ?? 0, pending:false, failed:false,
          scroll:view.scrollTop, first:firstLoadedRow(view),
        } : null
        if (!bookmark) useEarliest(view)
      }
    }
    const recovery = recovering.current
    if (recovery) {
      // A history commit can arrive before the browser dispatches the
      // scroll event. Check the real offset before restoring the old point.
      if (!replaced && readerMoved(view, recovery)) {
        if (recovery.first && previousBefore !== wire.history?.before) compensatePrepend(view, recovery.first)
        stopLooking()
      } else if (restoreBookmark(view, recovery.bookmark)) {
        recovering.current = null
        setPlaceNotice(null)
      } else if (!recovery.pending && !reconnecting &&
          (recovery.failed || recovery.pages >= HISTORY_RECOVERY_PAGES || !wire.history?.before)) {
        useEarliest(view)
      } else {
        recovery.scroll = view.scrollTop
        recovery.first = firstLoadedRow(view)
        setPlaceNotice('looking')
      }
    } else if (target.current && target.current.before !== wire.history?.before) {
      const key = target.current
      if (!key.row || !restoreBookmark(view, {id:key.row, offset:key.relative})) {
        view.scrollTop = key.priorScroll + (view.scrollHeight - key.priorHeight)
      }
      target.current = null
    } else if (following) {
      tail()
    } else if (!replaced && previousBefore && previousBefore !== wire.history?.before && reading.current) {
      // A page already in flight may complete after a manual stop. Its
      // prepend should not move the reader's newly chosen position either.
      restoreBookmark(view, reading.current)
    }
    if (!following && !recovering.current) reading.current = readBookmark(view)
  }, [wire.rows, wire.active, wire.cursor, wire.status, wire.history?.before, following,
    reconnecting, snapshotRevision, recheck])
  useEffect(() => {
    const recovery = recovering.current
    if (placeNotice !== 'looking' || !recovery || recovery.pending || recovery.failed ||
        recovery.pages >= HISTORY_RECOVERY_PAGES || reconnecting ||
        !wire.history?.before || wire.history.requested) return
    recovery.pending = true
    recovery.pages++
    const finish = (applied: boolean) => {
      if (recovering.current !== recovery) return
      recovery.pending = false
      recovery.failed = !applied
      checkPlace()
    }
    void Promise.resolve(onEarlier()).then(applied => finish(applied === true), () => finish(false))
  }, [placeNotice, reconnecting, wire.history, onEarlier, recheck])
  useEffect(() => {
    if (!following) return
    const view = viewport.current
    if (!view || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(() => tail())
    observer.observe(view)
    return () => observer.disconnect()
  }, [following])
  function beforePage() {
    if (wire.history?.requested || recovering.current) return
    const view = viewport.current
    const before = wire.history?.before
    if (!view || !before) return
    setPlaceNotice(null)
    const bookmark = readBookmark(view)
    target.current = {before, row:bookmark?.id ?? null, relative:bookmark?.offset ?? 0,
      priorScroll: view.scrollTop, priorHeight: view.scrollHeight}
    pauseReading()
    const pending = target.current
    const outcome = onEarlier()
    if (outcome) void outcome.then(applied => {
      if (!applied && target.current === pending) target.current = null
    })
  }

  return <main className="viewer" aria-labelledby="session-title">
    <SessionBar status={networkLabel} title={title}/>
    <output className="sr-only" data-applied-event aria-label="Applied event">{wire.cursor ? '#' + wire.cursor.padStart(4,'0') : ''}</output>
    {reconnecting && <div className="connection-strip">
      <span role="status"><i aria-hidden="true"/>{bootstrapping ? 'Opening the stream.' : 'Connection lost. Showing received activity.'}
        {wire.cursor && <span className="sr-only"> resume after #{wire.cursor.padStart(4,'0')}</span>}</span>
      {(connection === 'offline' || (connection === undefined && wire.attempt)) &&
        <Button variant="ghost" size="sm" className="ev-control" onClick={() => onRetry(wire.attempt ?? '')}>Retry now</Button>}
    </div>}
    {placeNotice && <div className="connection-strip reader-notice">
      <span role="status"><strong>{placeNotice === 'looking' ? 'Restoring your place.' : 'Couldn’t restore your place.'}</strong>
        {' '}{placeNotice === 'looking' ? 'Checking earlier activity.' :
          'Showing the earliest loaded activity. Follow is still paused.'}</span>
      <Button variant="ghost" size="sm" className="ev-control" onClick={stopLooking}>
        {placeNotice === 'looking' ? 'Stop looking' : 'Dismiss'}
      </Button>
    </div>}
    <section className="activity" aria-label="Activity">
      <div className="feed-scroll" aria-label="Session activity" aria-busy={placeNotice === 'looking'}
        aria-keyshortcuts="End" data-following={following} tabIndex={0} ref={viewport}
        onWheel={event => { if (recovering.current && event.deltaY) stopLooking() }}
        onTouchMove={() => { if (recovering.current) stopLooking() }}
        onKeyDown={event => {
          if (event.target === event.currentTarget && recovering.current &&
              ['ArrowUp','ArrowDown','PageUp','PageDown','Home'].includes(event.key)) stopLooking()
          if (event.key !== 'End' || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey ||
              event.target !== event.currentTarget || window.getSelection()?.toString()) return
          event.preventDefault()
          followLatest()
        }}
        onScroll={() => {
          const v = viewport.current
          if (!v) return
          const recovery = recovering.current
          if (recovery) {
            // Native scrollbar drags may send only a scroll event (no
            // usable pointer event). Ignore a delayed own scroll or the
            // browser clamping against the replacement's current extent.
            if (readerMoved(v, recovery)) stopLooking()
            else recovery.scroll = v.scrollTop
            return
          }
          if (following) {
            if (v.scrollHeight - v.clientHeight - v.scrollTop > 40) pauseReading()
          } else {
            reading.current = readBookmark(v)
          }
        }}>
        <div className="transcript">
          {wire.history?.before && <div className="history-slot"><Button variant="ghost" size="sm" className="ev-control"
            disabled={reconnecting || !!wire.history?.requested || placeNotice === 'looking'} onClick={beforePage}>Load earlier activity</Button></div>}
          <ol className="timeline">{transcript}
            {wire.active && <li className="timeline-row"><article className="response" aria-label="EV agent">
              <RenderText text={wire.active.text}/><span className="draft-flag">Streaming</span></article></li>}
          </ol>
        </div>
      </div>
      {!following && <div className="follow-rail"><span>Follow paused</span>
        <Button variant="outline" size="sm" className="ev-control jump" onClick={followLatest}
          title="Jump to latest (End)"><ArrowDown aria-hidden="true"/>Jump to latest</Button></div>}
    </section>
  </main>
}

function FixtureControls({mode, children}: {mode: string; children: React.ReactNode}) {
  return <footer className="fixture-toolbar" aria-label={mode}>
    <details><summary>Demo controls</summary><div>{children}</div></details>
  </footer>
}
function InlineDemo() {
  const [state, dispatch] = useReducer(model, undefined, initial)
  const { wire, view } = state
  const live = view === 'viewer' && wire.status !== 'ended'
  useEffect(() => {
    if (view !== 'viewer' || wire.status !== 'connecting' || wire.attempt === null) return
    const attempt = wire.attempt
    const timer = window.setTimeout(() => dispatch({type:'resume', attempt}), 6500)
    return () => window.clearTimeout(timer)
  }, [wire.status, wire.attempt, view])
  return <div className="shell">
    {view === 'invite' ? <Invite ended={wire.status === 'ended'} onWatch={() => dispatch({type:'watch'})}/> :
      wire.status === 'ended' ? <Ended reason={wire.reason === 'expired' || wire.reason === 'revoked' ? wire.reason : 'sharing_ended'} onLeave={() => dispatch({type:'leave'})}/> :
      <Viewer wire={wire} onEarlier={() => dispatch({type:'history'})} onRetry={attempt => dispatch({type:'resume', attempt})}/>}
    <FixtureControls mode="Local demo controls">
      {live && <><Button variant="ghost" size="sm" onClick={() => dispatch({type:'append'})} disabled={wire.status !== 'following' || state.update >= maxFixtureUpdates}>Next event</Button>
        <Button variant="ghost" size="sm" onClick={() => dispatch({type:'excerpt'})} disabled={wire.status !== 'following' || state.update >= maxFixtureUpdates}>Stream excerpt</Button>
        <Button variant="ghost" size="sm" onClick={() => dispatch({type:'disconnect'})} disabled={wire.status !== 'following'}>Drop connection</Button>
        <Button variant="ghost" size="sm" onClick={() => dispatch({type:'end', reason:'sharing_ended'})}>End share</Button>
        <Button variant="ghost" size="sm" onClick={() => dispatch({type:'leave'})}>Leave viewer</Button></>}
      <Button variant="ghost" size="sm" onClick={() => dispatch({type:'reset'})}>Reset demo</Button>
    </FixtureControls>
  </div>
}

function LoopbackDemo() {
  const [watching, setWatching] = useState(false)
  const {wire, snapshotRevision, status, resume, pause, leave, earlier} = useLoopback()
  function exit() { leave(); setWatching(false) }
  return <div className="shell">
    {!watching ? <Invite ended={wire.status === 'ended'} loopback onWatch={() => { setWatching(true); resume() }}/> :
      wire.status === 'ended' ? <Ended reason={wire.reason === 'expired' || wire.reason === 'revoked' ? wire.reason : 'sharing_ended'} onLeave={exit}/> :
      <Viewer key={wire.generation ?? ''} wire={wire} snapshotRevision={snapshotRevision} connection={status} onEarlier={earlier} onRetry={resume}/>}
    {watching && wire.status !== 'ended' && <FixtureControls mode="Loopback demo controls">
      {status === 'live' && <Button variant="ghost" size="sm" onClick={pause}>Drop connection</Button>}
      <Button variant="ghost" size="sm" onClick={exit}>Leave viewer</Button>
    </FixtureControls>}
  </div>
}

function ScenarioGallery({start}: {start: Scene}) {
  const [selection, setSelection] = useState(() => ({scene:start, wire:galleryWire(start), instance:0}))
  const {scene, wire} = selection
  function choose(next: Scene, finalize = false) {
    const url = new URL(window.location.href)
    url.searchParams.set('scenario', next)
    // Same document. The serialized/offline route never fetches session data.
    try { window.history.replaceState(null,'',url) } catch { /* file URL restrictions */ }
    setSelection(current => ({
      scene:next, wire:finalize ? finishGalleryDraft(current.wire) : galleryWire(next),
      instance:finalize ? current.instance : current.instance + 1,
    }))
  }
  return <div className="shell" data-gallery-scene={scene}>
    {wire.status === 'ended' ? <Ended reason="sharing_ended" onLeave={() => choose('batch')}/> :
      <Viewer key={selection.instance} wire={wire} initiallyPaused={scene === 'history'}
        expandExcerpts={scene === 'expanded'} onRetry={() => {}}
        onEarlier={() => setSelection(current => ({...current,wire:galleryEarlier(current.wire)}))}/>}
    <footer className="gallery-controls" aria-label="Synthetic scenario controls">
      <span>Preview fixture. Tool events carry kind and status; command and diff text here are message excerpts.</span>
      <nav aria-label="Feed scenarios">{sceneNames.map(name =>
        <Button key={name} variant="ghost" size="sm" aria-current={scene === name ? 'page' : undefined}
          onClick={() => choose(name)}>{sceneLabels[name]}</Button>)}
        {scene === 'draft' && <Button variant="secondary" size="sm" onClick={() => choose('final',true)}>Finalize draft</Button>}
      </nav>
    </footer>
  </div>
}

export function App() {
  const scenario = parseScene(new URLSearchParams(window.location.search).get('scenario'))
  if (scenario) return <ScenarioGallery start={scenario}/>
  // A standalone export remains self-contained with no requests. Only the
  // explicit loopback launcher URL activates a synthetic HTTP stream.
  return window.location.protocol === 'http:' && window.location.hostname === '127.0.0.1' &&
    new URLSearchParams(window.location.search).get('transport') === 'loopback'
    ? <LoopbackDemo/> : <InlineDemo/>
}
