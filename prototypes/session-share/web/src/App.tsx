import { ArrowDown, ArrowLeft, ArrowRight, Braces, Check, CircleAlert, CircleDot, Clock3, Eye, Folder, GitBranch, Link2, LockKeyhole, Radio, RefreshCw, Terminal, UsersRound, WifiOff } from './icons.tsx'
import { memo, useMemo, useEffect, useLayoutEffect, useReducer, useRef, useState } from 'react'
import { Badge } from './ui/badge.tsx'
import { Button } from './ui/button.tsx'
import { CopyExcerpt } from './CopyExcerpt.tsx'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from './ui/card.tsx'
import { Alert, AlertDescription, AlertTitle } from './ui/alert.tsx'
import { appendDemo, beginDemo, beginResume, finishResume, finishShare, loadEarlier, maxFixtureUpdates, session, streamText } from './demo.ts'
import type { EndReason } from './demo.ts'
import type { Row, Sequence } from '../../contract/src/protocol.ts'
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

type StatusTone = 'good' | 'warm' | 'quiet'
function Signal({children, tone = 'good'}: { children: React.ReactNode; tone?: StatusTone }) {
  return <Badge variant="outline" className={'signal ' + tone}><span aria-hidden="true" />{children}</Badge>
}
function Brand() {
  return <div className="brand"><span className="brand-mark" aria-hidden="true">ev</span><strong>EV</strong><span className="brand-label">Live collaboration</span></div>
}
function Meta({location = false}: {location?: boolean}) {
  return <div className="metadata"><span><Folder aria-hidden="true" />{session.project}</span>
    <span><GitBranch aria-hidden="true" />{session.branch}</span>
    {location && <span className="path">{session.scope}</span>}</div>
}

function Invite({ended, onWatch, loopback = false}: {ended: boolean; onWatch: () => void; loopback?: boolean}) {
  return <main className="gate bg-haze" aria-labelledby="invite-title">
    <Card className="invite-card">
      <CardHeader>
        <div className="symbol"><Link2 aria-hidden="true"/></div>
        <p className="eyebrow">Session invite</p>
        <CardTitle><h1 id="invite-title">{session.title}</h1></CardTitle>
        <CardDescription>{ended ? 'This viewer link is no longer active.' : session.host + ' invited you to watch an EV coding session.'}</CardDescription>
      </CardHeader>
      <CardContent>
        <div className="invite-meta"><Meta location /><Signal tone={ended ? 'quiet' : 'good'}>{ended ? 'Ended' : 'Live'}</Signal></div>
        <div className="read-permission">
          <Eye aria-hidden="true" />
          <div><strong>Read-only access</strong><p>See the conversation, tool status, and shared excerpts. No account or installation required.</p></div>
        </div>
        <Button onClick={onWatch} className="watch-button" size="lg" disabled={ended}>
          {ended ? 'Invite ended' : 'Watch live'}<ArrowRight aria-hidden="true" />
        </Button>
        <p className="quiet-note"><Clock3 aria-hidden="true"/>{ended ? 'Ask the host for a new invite.' : 'Access ends when the host ends sharing or the link expires.'}</p>
      </CardContent>
    </Card>
    <p className="fixture-label">Local demonstration · Invented session{loopback ? ', streamed over loopback' : ', no network connection'}</p>
  </main>
}
const endTitle: Record<EndReason,string> = {
  sharing_ended: 'This share has ended',
  revoked: 'Access was removed',
  expired: 'This link has expired',
}
function Ended({reason, onLeave}: {reason: EndReason; onLeave: () => void}) {
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => { heading.current?.focus() }, [])
  return <main className="gate bg-haze" aria-labelledby="ended-title">
    <Card className="ended-card">
      <CardHeader>
        <div className="symbol terminal-symbol"><LockKeyhole aria-hidden="true" /></div>
        <p className="eyebrow">Read-only session</p>
        <CardTitle><h1 tabIndex={-1} ref={heading} id="ended-title">{endTitle[reason]}</h1></CardTitle>
        <CardDescription>The transcript was cleared from this viewer. Ask {session.host} for a new invite to watch again.</CardDescription>
      </CardHeader>
      <CardContent><Button variant="outline" onClick={onLeave}><ArrowLeft aria-hidden="true"/>Back to invite</Button></CardContent>
    </Card>
  </main>
}

function RenderText({text}: {text: string}) {
  // Tiny presentation subset for synthetic excerpts, not an HTML/Markdown
  // renderer. All incoming text stays React text nodes, including filenames.
  const blocks = text.split(/\n\n(?=```(?:terminal|diff)\n)/)
  return <div className="message-copy">{blocks.map((block, index) => {
    const fence = /^```(terminal|diff)\n([\s\S]*)\n```$/.exec(block)
    if (!fence) return <p key={index}>{block}</p>
    const diff = fence[1] === 'diff'
    const lines = fence[2].split('\n')
    const label = diff ? lines.shift() : 'Release probe'
    return <div className="code-pane" key={index}>
      <div className="code-caption">{diff ? <Braces aria-hidden="true"/> : <Terminal aria-hidden="true"/>}<span>{label}</span><span className="excerpt">{diff ? 'DIFF' : 'TERMINAL EXCERPT'}</span><CopyExcerpt text={fence[2]} kind={diff ? 'diff' : 'terminal'}/></div>
      <pre tabIndex={0} aria-label={diff ? 'Read-only diff excerpt' : 'Read-only terminal excerpt'}>{lines.map((line, i) =>
        <span key={i} className={diff ? line[0] === '+' ? 'added' : line[0] === '-' ? 'removed' : undefined : undefined}>{line}{i + 1 < lines.length ? '\n' : ''}</span>
      )}</pre>
    </div>
  })}</div>
}
const times: Record<string,string> = { ask: '10:42:16', plan: '10:42:20', trace: '10:42:28', diff: '10:42:31', 'plan-tests': '10:42:34', validation: '10:42:37' }
const phase: Record<Extract<Row,{kind: 'tool'}>['phase'],string> = { running: 'Running', done: 'Completed', failed: 'Failed', interrupted: 'Interrupted', skipped: 'Skipped' }
const tools: Record<Extract<Row,{kind: 'tool'}>['tool'],string> = { shell: 'Shell tool', file: 'File tool', search: 'Search tool', other: 'Tool' }
const SessionRow = memo(function SessionRow({row}: {row: Row}) {
  if (row.kind === 'tool') return <li data-row={row.id} className="timeline-row">
    <span className="avatar tool-avatar"><Terminal aria-hidden="true"/></span>
    <div className="tool-tile"><div><strong>{tools[row.tool]}</strong><span>Recorded tool status · no input</span></div>
      <Signal tone={row.phase === 'running' ? 'good' : row.phase === 'failed' ? 'warm' : 'quiet'}>{phase[row.phase]}</Signal>
    </div>
  </li>
  if (row.kind === 'turn') return <li data-row={row.id} className="timeline-row marker"><CircleDot aria-hidden="true"/>Turn {phase[row.phase].toLowerCase()}</li>
  const host = row.role === 'human'
  return <li data-row={row.id} className="timeline-row">
    <span className={'avatar ' + (host ? 'human' : row.role === 'system' ? 'system' : 'agent')} aria-hidden="true">{host ? 'AV' : row.role === 'system' ? '·' : 'ev'}</span>
    <article aria-label={host ? 'Avery' : row.role === 'assistant' ? 'EV agent' : 'Session'}>
      <div className="row-head"><strong>{host ? 'Avery' : row.role === 'assistant' ? 'EV agent' : 'Session'}</strong>
        {times[row.id] && <time className="mono">{times[row.id]}</time>}</div>
      <RenderText text={row.text}/>
    </article>
  </li>
})

function CursorLabel({cursor}: {cursor: Sequence | null}) {
  return <span className="mono">{cursor ? '#' + cursor.padStart(4,'0') : '—'}</span>
}
type ViewerProps = {
  wire: State
  onEarlier: () => void | Promise<boolean>
  onRetry: (attempt: string) => void
  onLeave: () => void
  connection?: ConnectionStatus
}
function Viewer({wire, onEarlier, onRetry, onLeave, connection}: ViewerProps) {
  const viewport = useRef<HTMLDivElement>(null)
  const title = useRef<HTMLHeadingElement>(null)
  const [following, setFollowing] = useState(true)
  const lastFollowed = useRef(wire.cursor)
  const target = useRef<{ before: string; row: string | null; relative: number; priorScroll: number; priorHeight: number } | null>(null)
  const reconnecting = connection === undefined
    ? wire.status === 'connecting' || wire.status === 'resnapshot'
    : connection !== 'live'
  const bootstrapping = connection === 'connecting' && wire.rows.length === 0
  const networkLabel = bootstrapping ? 'Connecting' : reconnecting ? 'Reconnecting' : 'Live'
  const unseen = !following && wire.cursor !== null && wire.cursor !== lastFollowed.current
  const transcript = useMemo(() => wire.rows.map(row => <SessionRow key={row.id} row={row}/>), [wire.rows])

  function tail() {
    const view = viewport.current
    if (view) view.scrollTop = Math.max(0, view.scrollHeight - view.clientHeight)
  }
  function followLatest() {
    setFollowing(true)
    lastFollowed.current = wire.cursor
    tail()
  }
  function switchFollow() {
    if (following) setFollowing(false)
    else followLatest()
  }

  useEffect(() => { title.current?.focus() }, [])
  useLayoutEffect(() => {
    const view = viewport.current
    if (!view) return
    if (target.current && target.current.before !== wire.history?.before) {
      const key = target.current
      const row = Array.from(view.querySelectorAll<HTMLElement>('[data-row]')).find(node => node.dataset.row === key.row)
      view.scrollTop = row ? view.scrollTop + row.getBoundingClientRect().top - view.getBoundingClientRect().top - key.relative
        : key.priorScroll + (view.scrollHeight - key.priorHeight)
      target.current = null
    } else if (following) {
      tail()
    }
    if (following && wire.cursor !== null) lastFollowed.current = wire.cursor
  }, [wire.rows, wire.active, wire.cursor, wire.status, wire.history?.before, following])
  useEffect(() => {
    if (!following) return
    const view = viewport.current
    if (!view || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(() => tail())
    observer.observe(view)
    return () => observer.disconnect()
  }, [following])
  function beforePage() {
    if (wire.history?.requested) return
    const view = viewport.current
    const before = wire.history?.before
    if (!view || !before) return
    const top = view.getBoundingClientRect().top
    const first = Array.from(view.querySelectorAll<HTMLElement>('[data-row]')).find(row => row.getBoundingClientRect().bottom > top)
    target.current = {before, row: first?.dataset.row ?? null, relative: (first?.getBoundingClientRect().top ?? top) - top,
      priorScroll: view.scrollTop, priorHeight: view.scrollHeight}
    setFollowing(false)
    const pending = target.current
    const outcome = onEarlier()
    if (outcome) void outcome.then(applied => {
      if (!applied && target.current === pending) target.current = null
    })
  }

  return <main className="viewer" aria-labelledby="session-title">
    <header className="session-head">
      <div><p className="eyebrow"><Radio aria-hidden="true"/>Shared session</p><h1 ref={title} tabIndex={-1} id="session-title">{session.title}</h1><Meta location /></div>
      <div className="session-actions"><Signal tone={reconnecting ? 'warm' : 'good'}>{networkLabel}</Signal>
        <Button onClick={onLeave} variant="ghost" size="sm" className="leave">Leave viewer</Button></div>
    </header>
    <div className="viewer-grid">
      <section className="activity" aria-labelledby="activity-title">
        <div className="activity-bar">
          <div><h2 id="activity-title">Activity</h2><Badge variant="outline" className={following ? 'following-tag' : 'paused-tag'}>{following ? 'Following' : 'Follow paused'}</Badge></div>
          <Button variant="outline" size="sm" onClick={switchFollow} aria-pressed={following} className="follow-button">
            {following ? <Check aria-hidden="true"/> : <ArrowDown aria-hidden="true"/>}
            {following ? 'Following live' : 'Follow live'}<kbd>End</kbd>
          </Button>
        </div>
        {reconnecting && <Alert className="network-alert"><WifiOff aria-hidden="true"/>
          <AlertTitle>{bootstrapping ? 'Opening the stream' : 'Connection interrupted'}</AlertTitle>
          <AlertDescription>
            {bootstrapping ? 'Waiting for the initial activity.' : 'Showing received activity. Your reading position is kept.'}
            {(!bootstrapping || wire.cursor) &&
              <span className="resume-cursor">{connection === undefined ? 'Auto retry · ' : ''}resume after <CursorLabel cursor={wire.cursor} /></span>}
          </AlertDescription>
          {(connection === 'offline' || (connection === undefined && wire.attempt)) &&
            <Button variant="outline" size="sm" className="retry" onClick={() => onRetry(wire.attempt ?? '')}><RefreshCw aria-hidden="true"/>Retry now</Button>}
        </Alert>}
        <div className="feed-scroll" aria-label="Session activity" tabIndex={0} ref={viewport}
          onKeyDown={event => {
            if (event.key !== 'End' || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey ||
                event.target !== event.currentTarget || window.getSelection()?.toString()) return
            event.preventDefault()
            followLatest()
          }}
          onScroll={() => {
            const v = viewport.current
            if (following && v && v.scrollHeight - v.clientHeight - v.scrollTop > 40) setFollowing(false)
          }}>
          <div className="transcript">
            {wire.history?.before && <div className="history-slot"><Button variant="ghost" size="sm" disabled={reconnecting || !!wire.history?.requested} onClick={beforePage}>Load earlier activity</Button></div>}
            <ol className="timeline">{transcript}
              {wire.active && <li className="timeline-row"><span className="avatar agent" aria-hidden="true">ev</span>
                <article><div className="row-head"><strong>EV agent</strong><span className="draft-flag">Streaming</span></div><RenderText text={wire.active.text}/></article></li>}
            </ol>
          </div>
        </div>
        <div className="viewer-footer">
          <div><LockKeyhole aria-hidden="true"/><span><strong>Read-only</strong><span className="footer-extra">Prompts, approvals, and tool input stay with the host.</span></span></div>
          {!following && <Button variant="outline" size="sm" onClick={followLatest}><ArrowDown aria-hidden="true"/>{unseen ? 'New activity · Jump to latest' : 'Jump to latest'}</Button>}
        </div>
      </section>
      <aside aria-label="Session details" className="session-aside">
        <p className="eyebrow">Session details</p>
        <Card className="side-card"><CardHeader><CardTitle><UsersRound aria-hidden="true"/>Participants</CardTitle></CardHeader>
          <CardContent>
            <div className="person"><span className="avatar human">AV</span><strong>{session.host}</strong><Badge variant="secondary">Host</Badge></div>
            <div className="person"><span className="avatar agent">YO</span><strong>You</strong><Badge variant="secondary">Viewer</Badge></div>
          </CardContent></Card>
        <Card className="side-card"><CardHeader><CardTitle><Radio aria-hidden="true"/>Stream</CardTitle></CardHeader>
          <CardContent>
            <dl className="stream-info">
              <div><dt>Connection</dt><dd>{reconnecting ? 'Interrupted' : 'Connected'}</dd></div>
              <div><dt>Applied event</dt><dd><CursorLabel cursor={wire.cursor}/></dd></div>
              {!following && <div><dt>Last followed</dt><dd><CursorLabel cursor={lastFollowed.current}/></dd></div>}
            </dl>
            <p className="side-note">Events from the session, not a screen share. Scroll and follow affect only this viewer.</p>
          </CardContent></Card>
      </aside>
    </div>
  </main>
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
    <div className="topbar"><Brand/><div><Badge variant="outline" className="fixture-pill">Local fixture</Badge><Badge variant="outline" className="viewer-pill"><Eye aria-hidden="true"/>Read-only viewer</Badge></div></div>
    {view === 'invite' ? <Invite ended={wire.status === 'ended'} onWatch={() => dispatch({type:'watch'})}/> :
      wire.status === 'ended' ? <Ended reason={wire.reason === 'expired' || wire.reason === 'revoked' ? wire.reason : 'sharing_ended'} onLeave={() => dispatch({type:'leave'})}/> :
      <Viewer wire={wire} onEarlier={() => dispatch({type:'history'})} onRetry={attempt => dispatch({type:'resume', attempt})} onLeave={() => dispatch({type:'leave'})}/>}
    <footer className="fixture-toolbar" aria-label="Local demo controls">
      <span><CircleAlert aria-hidden="true"/>Fixture controls · no real invite or host</span>
      <div>
        {live && <><Button variant="ghost" size="sm" onClick={() => dispatch({type:'append'})} disabled={wire.status !== 'following' || state.update >= maxFixtureUpdates}>Next event</Button>
          <Button variant="ghost" size="sm" onClick={() => dispatch({type:'excerpt'})} disabled={wire.status !== 'following' || state.update >= maxFixtureUpdates}>Stream excerpt</Button>
          <Button variant="ghost" size="sm" onClick={() => dispatch({type:'disconnect'})} disabled={wire.status !== 'following'}>Drop connection</Button>
          <Button variant="ghost" size="sm" onClick={() => dispatch({type:'end', reason:'sharing_ended'})}>End share</Button></>}
        <Button variant="ghost" size="sm" onClick={() => dispatch({type:'reset'})}>Reset demo</Button>
      </div>
    </footer>
  </div>
}

function LoopbackDemo() {
  const [watching, setWatching] = useState(false)
  const {wire, status, resume, pause, leave, earlier} = useLoopback()
  function exit() { leave(); setWatching(false) }
  return <div className="shell">
    <div className="topbar"><Brand/><div><Badge variant="outline" className="fixture-pill">Loopback fixture</Badge><Badge variant="outline" className="viewer-pill"><Eye aria-hidden="true"/>Read-only viewer</Badge></div></div>
    {!watching ? <Invite ended={wire.status === 'ended'} loopback onWatch={() => { setWatching(true); resume() }}/> :
      wire.status === 'ended' ? <Ended reason={wire.reason === 'expired' || wire.reason === 'revoked' ? wire.reason : 'sharing_ended'} onLeave={exit}/> :
      <Viewer wire={wire} connection={status} onEarlier={earlier} onRetry={resume} onLeave={exit}/>}
    <footer className="fixture-toolbar" aria-label="Loopback controls">
      <span><CircleAlert aria-hidden="true"/>Synthetic HTTP stream · no EV host or invite</span>
      {watching && status === 'live' && <div><Button variant="ghost" size="sm" onClick={pause}>Drop connection</Button></div>}
    </footer>
  </div>
}

export function App() {
  // A standalone export remains self-contained with no requests. Only the
  // explicit loopback launcher URL activates a synthetic HTTP stream.
  return window.location.protocol === 'http:' && window.location.hostname === '127.0.0.1' &&
    new URLSearchParams(window.location.search).get('transport') === 'loopback'
    ? <LoopbackDemo/> : <InlineDemo/>
}
