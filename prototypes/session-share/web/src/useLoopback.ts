import { useEffect, useRef, useState } from 'react'
import { empty, reduce } from '../../contract/src/reducer.ts'
import type { Action, State } from '../../contract/src/reducer.ts'
import type { Frame } from '../../contract/src/protocol.ts'
import { createDemoConnection } from './network.ts'
import type { ConnectionStatus } from './network.ts'

type Connection = ReturnType<typeof createDemoConnection>

// The wire reducer stays synchronous so fetch reconnect uses applied state,
// not a React commit or an SSE parser id. React only reflects that state.
export function useLoopback() {
  const [{ wire, snapshotRevision }, render] = useState(() => ({wire:empty(), snapshotRevision:0}))
  const current = useRef(wire)
  const revision = useRef(0)
  const connection = useRef<Connection | null>(null)
  const [status, setStatus] = useState<ConnectionStatus>('offline')
  const serial = useRef(0)
  const nextAttempt = () => 'loopback-' + ++serial.current
  function dispatch(action: Action): State {
    const next = reduce(current.current, action)
    current.current = next
    render({wire:next, snapshotRevision:revision.current})
    return next
  }

  function receive(frame: Frame) {
    if (frame.type === 'snapshot' || (frame.type === 'ended' && current.current.generation !== frame.generation)) {
      if (frame.type === 'snapshot') revision.current++
      // Publish the replacement and its snapshot stamp together. Do not
      // render the temporary empty connecting projection of a fresh attempt.
      current.current = reduce(current.current, {type:'connect', generation:frame.generation, attempt:nextAttempt(), fresh:true})
    }
    const attempt = current.current.attempt
    if (!attempt) return
    const next = dispatch({type:'frame', attempt, frame})
    if (next.status === 'resnapshot') {
      // Contract rejection must not appear live. Offer a user-triggered fresh
      // snapshot, and don't retry indefinitely with the same bad producer.
      connection.current?.close()
      setStatus('offline')
    } else if (next.generation !== null && next.cursor !== null) {
      connection.current?.setApplied({generation:next.generation, cursor:next.cursor})
    }
  }

  function receiveStatus(next: ConnectionStatus) {
    const state = current.current
    if (next === 'offline' && state.generation !== null && state.cursor !== null &&
        state.status !== 'ended') {
      // Keep durable rows visible, retire the old active baseline and any
      // outstanding history request before another attempt can apply.
      dispatch({type:'connect', generation:state.generation, attempt:nextAttempt()})
    }
    setStatus(next)
  }

  function resume() {
    const state = current.current
    if (state.status === 'ended') return
    connection.current ??= createDemoConnection({onFrame:receive, onStatus:receiveStatus})
    const {generation, cursor} = state
    if (generation !== null && cursor !== null) {
      dispatch({type:'connect', generation, attempt:nextAttempt()})
      void connection.current.connect({generation, cursor})
    } else {
      void connection.current.connect()
    }
  }

  function pause() {
    connection.current?.close()
    receiveStatus('offline')
  }

  function leave() {
    pause()
    if (current.current.status !== 'ended') {
      const reset = empty()
      current.current = reset
      render({wire:reset, snapshotRevision:revision.current})
    }
  }

  async function earlier(): Promise<boolean> {
    const {generation, attempt, history} = current.current
    if (!generation || !attempt || !history?.before || history.requested !== null || !connection.current) return false
    const before = history.before
    if (dispatch({type:'page_begin', attempt, before}).history?.requested !== before) return false
    const outcome = await connection.current.history({generation, at:history.at, before})
    const applied = current.current
    const accepted = outcome === 'delivered' && applied.generation === generation && applied.attempt === attempt &&
      applied.history?.at === history.at && applied.history.requested === null && applied.history.fetched.has(before)
    if (!accepted && outcome !== 'reset') dispatch({type:'page_failed', attempt, before})
    return accepted
  }

  useEffect(() => () => connection.current?.close(), [])
  return {wire, snapshotRevision, status, resume, pause, leave, earlier}
}
