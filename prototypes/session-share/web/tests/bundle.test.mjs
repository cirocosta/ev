import assert from 'node:assert/strict'
import { test } from 'node:test'
import { readdir } from 'node:fs/promises'
import { Window } from 'happy-dom'

test('compiled React guest flow: cursor, follow, resume, and terminal end', async () => {
  const names = await readdir(new URL('../dist/assets/', import.meta.url))
  const bundle = names.find(name => name.endsWith('.js'))
  assert.ok(bundle, 'run npm run build first')
  const window = new Window({ url: 'https://ev-demo.example/' })
  // Run the built browser bundle, not mock JSX or an alternate reducer. No
  // native layout engine here; geometry below is a deterministic DOM fixture.
  for (const name of ['window','document','navigator','HTMLElement','HTMLIFrameElement','Element','Node','Event','MouseEvent','KeyboardEvent','MutationObserver']) {
    Object.defineProperty(globalThis, name, { value: name === 'window' ? window : window[name], configurable:true })
  }
  const originalFetch = globalThis.fetch
  let transportCalls = 0
  globalThis.fetch = () => { transportCalls++; throw new Error('not expected in local fixture') }
  const resumeCallbacks = []
  const nativeSetTimeout = window.setTimeout.bind(window)
  const nativeClearTimeout = window.clearTimeout.bind(window)
  window.setTimeout = (fn, ms, ...rest) => {
    if (ms === 6500) { resumeCallbacks.push(fn); return -(resumeCallbacks.length) }
    return nativeSetTimeout(fn, ms, ...rest)
  }
  window.clearTimeout = id => { if (id > 0) nativeClearTimeout(id) }

  const { document } = window
  document.body.innerHTML = '<div id="root"></div>'
  const button = txt => Array.from(document.querySelectorAll('button')).find(node => node.textContent.includes(txt))
  const click = txt => {
    const node = button(txt)
    assert.ok(node, txt)
    assert.equal(node.disabled, false, txt)
    node.click()
  }
  const content = () => document.querySelector('main')?.textContent ?? ''
  const until = async (fn, label) => {
    for (let i = 0; i < 100; i++) {
      if (fn()) return
      await new Promise(resolve => setTimeout(resolve, 10))
    }
    assert.fail(label + ': ' + content().slice(0, 320))
  }
  const row = id => document.querySelector(`[data-row="${id}"]`)
  try {
    await import(new URL('../dist/assets/' + bundle, import.meta.url))
    await until(() => button('Watch live'), 'joined landing')
    assert.equal(document.querySelectorAll('[data-slot=card]').length, 1)
    assert.equal(button('Watch live').dataset.slot, 'button')
    assert.equal(row('ask'), null)
    click('Watch live')
    await until(() => row('validation'), 'snapshot rendered')
    assert.match(content(), /#0182/)
    assert.match(content(), /Shell tool.*Running/)
    assert.equal(document.querySelectorAll('textarea,input,form').length, 0)
    assert.equal(document.querySelectorAll('pre').length, 2)
    assert.match(document.querySelector('pre').textContent, /cargo test --release -p ev-desk md_preview/)
    assert.match(document.querySelector('pre .added').textContent, /compatible_build/)

    const copied = []
    Object.defineProperty(window.navigator, 'clipboard', { configurable:true,
      value:{writeText:async value => { copied.push(value) }} })
    document.querySelector('[aria-label="Copy diff"]').click()
    await until(() => document.querySelector('[aria-label="Copy diff"]').textContent === 'Copied', 'diff copy confirmation')
    assert.deepEqual(copied, ['crates/ev-desk/src/md_preview/adopt.rs\n- || asked.geometry != geometry\n+ || !asked.geometry.compatible_build(geometry)'])
    Object.defineProperty(window.navigator, 'clipboard', { configurable:true,
      value:{writeText:async () => { throw new Error('clipboard not available') }} })
    document.querySelector('[aria-label="Copy terminal excerpt"]').click()
    await until(() => content().includes('Select text to copy'), 'clipboard failure preserves manual copy')

    const viewport = document.querySelector('.feed-scroll')
    Object.defineProperties(viewport, {scrollHeight:{get:() => 1100}, clientHeight:{get:() => 400}})
    viewport.scrollTop = 180
    viewport.dispatchEvent(new window.Event('scroll'))
    await until(() => content().includes('Follow paused'), 'scroll up independently paused')
    click('Stream excerpt')
    await until(() => document.querySelector('.draft-flag'), 'provisional row shown')
    assert.equal(row('update-0'), null)
    click('Next event')
    await until(() => row('update-0'), 'durable row replaced the provisional')
    assert.equal(document.querySelector('.draft-flag'), null)
    assert.equal(document.querySelectorAll('[data-row="update-0"]').length, 1)
    assert.equal(viewport.scrollTop, 180)
    assert.match(content(), /#0183/)
    assert.ok(button('New activity'))

    click('Drop connection')
    await until(() => document.querySelector('[data-slot=alert]'), 'reconnect banner')
    assert.match(content(), /resume after #0183/)
    assert.ok(row('ask'), 'durable rows stay visible')
    assert.equal(viewport, document.querySelector('.feed-scroll'))
    click('Retry now')
    await until(() => row('update-1'), 'incremental replay')
    assert.match(content(), /#0184/)
    assert.equal(document.querySelector('[data-slot=alert]'), null)
    assert.equal(viewport.scrollTop, 180)

    const nested = document.querySelector('pre')
    const nestedEnd = new window.KeyboardEvent('keydown',{key:'End',bubbles:true,cancelable:true})
    nested.dispatchEvent(nestedEnd)
    assert.equal(nestedEnd.defaultPrevented, false, 'nested code keeps default End behavior')
    const scopedEnd = new window.KeyboardEvent('keydown',{key:'End',bubbles:true,cancelable:true})
    viewport.dispatchEvent(scopedEnd)
    await until(() => button('Following live'), 'scoped keyboard follow')
    assert.equal(scopedEnd.defaultPrevented, true)
    assert.equal(viewport.scrollTop, 700)
    assert.equal(button('Following live').getAttribute('aria-pressed'), 'true')

    click('Load earlier')
    await until(() => row('context'), 'earlier page applied')
    assert.equal(document.querySelector('[data-row]').dataset.row, 'context')
    assert.equal(button('Load earlier'), undefined)
    click('Drop connection')
    await until(() => resumeCallbacks.length >= 2, 'new resume scheduled')
    const late = resumeCallbacks.at(-1)
    click('End share')
    await until(() => content().includes('This share has ended'), 'terminal end')
    late()
    await new Promise(resolve => setTimeout(resolve, 30))
    assert.match(content(), /This share has ended/)
    assert.equal(row('ask'), null)
    assert.equal(button('Retry now'), undefined)
    assert.equal(document.querySelector('pre'), null)
    click('Back to invite')
    await until(() => button('Invite ended'), 'ended invite')
    assert.equal(button('Invite ended').disabled, true)
    click('Reset demo')
    await until(() => button('Watch live'), 'explicit reset makes new simulation possible')
    assert.equal(transportCalls, 0)
  } finally {
    globalThis.fetch = originalFetch
    await window.happyDOM.close()
  }
})
