import assert from 'node:assert/strict'
import { readFile, readdir } from 'node:fs/promises'
import { test } from 'node:test'
import { Window } from 'happy-dom'
import { launchViewer } from '../loopback.mjs'

test('compiled viewer consumes actual same-origin HTTP, resumes the applied cursor, and clears ended state', async t => {
  const fixture = await launchViewer({intervalMs: 0})
  const browser = new Window({url: fixture.origin + '/?transport=loopback'})
  const nativeFetch = globalThis.fetch
  const requests = []
  const names = ['window','document','navigator','HTMLElement','HTMLIFrameElement','Element','Node','Event','MouseEvent','KeyboardEvent','MutationObserver']
  const oldGlobals = new Map(names.map(name => [name, Object.getOwnPropertyDescriptor(globalThis, name)]))
  for (const name of names) Object.defineProperty(globalThis, name, {value: name === 'window' ? browser : browser[name], configurable: true})
  globalThis.fetch = (target, options) => {
    assert.match(target, /^\/share\/v1\/sessions\/demo\//, 'only relative fixture URL')
    requests.push(target)
    return nativeFetch(fixture.origin + target, options)
  }
  t.after(async () => {
    globalThis.fetch = nativeFetch
    for (const [name, descriptor] of oldGlobals) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor)
      else delete globalThis[name]
    }
    await Promise.all([fixture.close(), browser.happyDOM.close()])
  })
  const dist = new URL('../dist/assets/', import.meta.url)
  const asset = (await readdir(dist)).find(name => name.endsWith('.js'))
  assert.ok(asset, 'run npm run build first')
  assert.equal((await nativeFetch(fixture.origin + '/assets/' + asset)).status, 200)
  const faces = (await readdir(dist)).filter(name => name.endsWith('.ttf'))
  assert.equal(faces.length, 4)
  for (const face of faces) {
    const family = /^(IBMPlex(?:Sans|Mono)-(?:Regular|Medium|SemiBold))-[A-Za-z0-9_-]+\.ttf$/.exec(face)?.[1]
    assert.ok(family, 'repo-owned Plex font file')
    const response = await nativeFetch(fixture.origin + '/assets/' + face)
    assert.equal(response.status, 200)
    assert.equal(response.headers.get('Content-Type'), 'font/ttf')
    const original = await readFile(new URL('../../../../crates/ev-fonts/fonts/' + family + '.ttf', import.meta.url))
    assert.deepEqual(Buffer.from(await response.arrayBuffer()), original)
  }
  const {document} = browser
  document.body.innerHTML = '<div id="root"></div>'
  const content = () => document.querySelector('main')?.textContent ?? ''
  const button = label => Array.from(document.querySelectorAll('button')).find(node => node.textContent.includes(label))
  const click = label => {
    const target = button(label)
    assert.ok(target && !target.disabled, label)
    target.click()
  }
  const until = async (condition, name) => {
    for (let tries = 0; tries < 200; tries++) {
      if (condition()) return
      await new Promise(resolve => setTimeout(resolve, 10))
    }
    assert.fail(name + ': ' + content().slice(0, 160))
  }
  // This loads the production asset without declaring native browser/layout
  // coverage. Fetch still traverses real Node TCP paths.
  await import(new URL(asset, dist))
  await until(() => button('Watch session'), 'invite')
  assert.equal(requests.length, 0, 'no network before a deliberate join')
  click('Watch session')
  await until(() => document.querySelector('.fixture-toolbar details'), 'fixture disclosure')
  document.querySelector('.fixture-toolbar details').open = true
  await until(() => button('Drop connection'), 'initial baseline + caught up')
  assert.equal(requests.filter(path => path.endsWith('/snapshot')).length, 1)
  assert.equal(document.querySelectorAll('[data-row]').length, 8)

  click('Load earlier')
  await until(() => document.querySelectorAll('[data-row]').length === 16, 'anchor page')
  const first = fixture.append('visible loopback delta')
  await until(() => content().includes('visible loopback delta'), 'durable delta')
  assert.equal(first, '9007199254740992')
  click('Drop connection')
  await until(() => button('Retry now'), 'explicit read-only retry')
  assert.match(content(), new RegExp(first), 'old cursor remains visible')
  assert.match(content(), /visible loopback delta/, 'age-out not mistaken for terminal')
  fixture.append('replayed after a real TCP disconnect')
  click('Retry now')
  await until(() => content().includes('replayed after a real TCP disconnect') && button('Drop connection'), 'replay then live')
  assert.equal(requests.filter(path => path.endsWith('/snapshot')).length, 1)
  assert.match(requests.filter(path => path.includes('/events?')).at(-1), new RegExp('after=' + first + '$'))

  fixture.end('sharing_ended')
  await until(() => content().includes('Sharing ended'), 'terminal')
  assert.equal(document.querySelectorAll('[data-row]').length, 0)
  assert.equal(button('Retry now'), undefined)
  click('Back to invite')
  await until(() => button('Invite ended')?.disabled, 'ended invite stays closed')
})
