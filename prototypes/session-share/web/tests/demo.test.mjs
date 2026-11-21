import assert from 'node:assert/strict'
import { test } from 'node:test'
import { appendDemo, beginDemo, beginResume, finishResume, finishShare, loadEarlier, streamText } from '../src/demo.ts'

test('fixture frames model active replace, stable durable identity and applied-cursor resume', () => {
  const fresh = beginDemo('initial')
  assert.equal(fresh.status, 'following')
  assert.equal(fresh.cursor, '182')
  assert.equal(fresh.active, null)
  const active = streamText(fresh, 'initial', 1, 0, 'expanding text')
  assert.equal(active.active?.id, 'update-0')
  assert.equal(active.cursor, fresh.cursor, 'replaceable text does not advance the durable cursor')
  const durable = appendDemo(active, 'initial', 0)
  assert.equal(durable.active, null)
  assert.equal(durable.cursor, '183')
  assert.equal(durable.rows.filter(row => row.id === 'update-0').length, 1)
  const before = beginResume(durable, 'resume')
  assert.equal(before.status, 'connecting')
  assert.equal(before.cursor, durable.cursor)
  assert.equal(before.rows, durable.rows)
  assert.equal(finishResume(before, 'initial'), before, 'stale attempt cannot change the connection')
  const replay = appendDemo(before, 'resume', 1)
  const following = finishResume(replay, 'resume')
  assert.equal(following.status, 'following')
  assert.equal(following.cursor, '184')
  const older = loadEarlier(following)
  assert.deepEqual(older.rows.slice(0, 2).map(row => row.id), ['context', 'scope'])
  assert.equal(older.cursor, following.cursor, 'earlier pages do not advance the live cursor')
})

test('all terminal reasons purge rows, provisional text and cursor', () => {
  const prepared = streamText(beginDemo('initial'), 'initial', 1, 0, 'expanding text')
  for (const reason of ['expired','revoked','sharing_ended']) {
    const ended = finishShare(prepared,'initial',reason)
    assert.equal(ended.status,'ended')
    assert.equal(ended.reason,reason)
    assert.deepEqual(ended.rows,[])
    assert.equal(ended.active,null)
    assert.equal(ended.cursor,null)
    assert.equal(beginResume(ended,'later'),ended)
  }
})
