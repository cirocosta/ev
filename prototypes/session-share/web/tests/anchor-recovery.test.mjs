import assert from 'node:assert/strict'
import { readdir } from 'node:fs/promises'
import { test } from 'node:test'
import { Window } from 'happy-dom'
import { launchViewer } from '../loopback.mjs'

test('paused compiled viewer restores same-generation 409 snapshots, and caps missing-row recovery', async t => {
  const fixture = await launchViewer({intervalMs:0, fixtureOptions:{replayFrames:2}})
  const browser = new Window({url:fixture.origin + '/?transport=loopback'})
  const nativeFetch = globalThis.fetch
  const names = ['window','document','navigator','HTMLElement','HTMLIFrameElement','Element','Node','Event','MouseEvent','KeyboardEvent','MutationObserver']
  const oldGlobals = new Map(names.map(name => [name, Object.getOwnPropertyDescriptor(globalThis,name)]))
  for (const name of names) Object.defineProperty(globalThis, name, {value:name === 'window' ? browser : browser[name], configurable:true})
  const requests = []
  globalThis.fetch = async (path, options) => {
    assert.match(path, /^\/share\/v1\/sessions\/demo\//)
    const response = await nativeFetch(fixture.origin + path, options)
    requests.push({path, status:response.status})
    return response
  }
  t.after(async () => {
    globalThis.fetch = nativeFetch
    for (const [name, descriptor] of oldGlobals) {
      if (descriptor) Object.defineProperty(globalThis,name,descriptor)
      else delete globalThis[name]
    }
    await Promise.all([fixture.close(),browser.happyDOM.close()])
  })

  const {document}=browser
  document.body.innerHTML = '<div id="root"></div>'
  const content = () => document.querySelector('main')?.textContent ?? ''
  const button = label => [...document.querySelectorAll('button')].find(node => node.textContent.includes(label))
  const click = label => {
    const target = button(label)
    assert.ok(target && !target.disabled,label)
    target.click()
  }
  const until = async (predicate,label) => {
    for (let i=0;i<250;i++) {
      if (predicate()) return
      await new Promise(resolve=>setTimeout(resolve,8))
    }
    assert.fail(label + ': ' + content().slice(0,350))
  }
  const viewport = () => document.querySelector('.feed-scroll')
  const row = n => document.querySelector(`[data-row="row_${n}"]`)
  const current = () => document.querySelector('[data-applied-event]')?.textContent?.slice(1)
  const rect = (top,height) => ({x:0,y:top,left:0,right:900,top,bottom:top+height,width:900,height})
  const rowHeight = node => node.getAttribute('data-row') === 'row_25' ? 190 : 96
  const historyHeight = () => viewport()?.querySelector('.history-slot') ? 48 : 0
  const actualRect = browser.HTMLElement.prototype.getBoundingClientRect
  // This is a deterministic layout fixture in Happy DOM, not a native
  // browser claim. Different row heights simulate a tall code/diff block.
  browser.HTMLElement.prototype.getBoundingClientRect = function() {
    if (this.classList.contains('feed-scroll')) return rect(164,304)
    if (this.hasAttribute('data-row')) {
      let top = 164 + historyHeight() - viewport().scrollTop
      for (const sibling of this.parentElement.children) {
        if (sibling === this) break
        top += rowHeight(sibling)
      }
      return rect(top,rowHeight(this))
    }
    return actualRect.call(this)
  }

  const dist = new URL('../dist/assets/',import.meta.url)
  const bundle = (await readdir(dist)).find(name => name.endsWith('.js'))
  assert.ok(bundle, 'run npm run build first')
  await import(new URL(bundle,dist))
  await until(() => button('Watch session'),'invite')
  click('Watch session')
  await until(() => document.querySelector('.fixture-toolbar details'), 'fixture disclosure')
  document.querySelector('.fixture-toolbar details').open = true
  await until(() => button('Drop connection'),'live initial')
  const view = viewport()
  Object.defineProperties(view,{
    clientHeight:{get:()=>304},scrollHeight:{get:()=>historyHeight()+[...view.querySelectorAll('[data-row]')].reduce((value,node)=>value+rowHeight(node),0)},
  })
  let start = fixture.append('An older Markdown adoption patch.\n\n```diff\ncrates/ev-desk/src/md_preview/adopt.rs\n- old geometry\n+ compatible width\n```')
  await until(() => current()===start && row(25)?.querySelector('pre'), 'initial diff')
  for(let i=0;i<4;i++) {
    start=fixture.append('Already visible newer activity ' + i)
    await until(() => current()===start, 'newer activity before drop')
  }

  const offset = () => row(25).getBoundingClientRect().top - view.getBoundingClientRect().top
  const desired = -27
  view.scrollTop += offset()-desired
  view.dispatchEvent(new browser.Event('scroll'))
  await until(() => viewport()?.dataset.following==='false','paused inside diff')
  assert.equal(offset(),desired)

  async function ageOut(count, label, finish) {
    const before=requests.length, staleCursor=current()
    click('Drop connection')
    await until(() => button('Retry now'),'explicit offline')
    for(let i=0;i<count;i++) fixture.append(label+' '+i)
    click('Retry now')
    await until(() => button('Drop connection') && finish(),label)
    assert.equal(viewport(),view,'new snapshot does not replace same-generation viewer')
    const read=requests.slice(before)
    assert.match(read[0].path,new RegExp('/events\\?.*after='+staleCursor+'$'))
    assert.equal(read[0].status,409,'actual expired applied cursor')
    assert.equal(read.filter(({path})=>path.endsWith('/snapshot')).length,1)
    return read.filter(({path})=>path.includes('/history?')).length
  }
  // Order 25 is still in the eight-row tail after three newer messages.
  const immediate=await ageOut(3,'same snapshot restores',()=>row(25) && offset()===desired)
  assert.equal(immediate,0,'no page requested for present row')
  assert.match(content(),/Follow paused/)

  // Six further updates place it outside the tail, but within page one.
  const paged=await ageOut(6,'history page restores',()=>row(25) && offset()===desired && !button('Stop looking'))
  assert.equal(paged,1)
  assert.match(content(),/Follow paused/)
  assert.equal(offset(),desired,'same visible point in a tall diff after prepending data')

  // Thirty further updates put the old location beyond two auto pages.
  const fallback=await ageOut(30,'bounded fallback',()=>content().includes('Couldn’t restore your place'))
  assert.equal(fallback,2,'do not walk unbounded history')
  assert.equal(row(25),null)
  assert.equal(view.scrollTop,0)
  assert.match(content(),/Showing the earliest loaded activity\. Follow is still paused/)
  assert.equal(view.dataset.following,'false')
  click('Dismiss')
  await until(() => !content().includes('Couldn’t restore your place'),'dismiss fallback notice')
  click('Jump to latest')
  await until(() => viewport()?.dataset.following==='true','explicit follow')
  assert.equal(view.scrollTop,view.scrollHeight-view.clientHeight)

  click('Leave viewer')
  await until(() => button('Watch session'),'leave clears old view')
  assert.equal(viewport(),null)
  click('Watch session')
  await until(() => document.querySelector('.fixture-toolbar details'), 'fixture disclosure')
  document.querySelector('.fixture-toolbar details').open = true
  await until(() => button('Drop connection') && viewport(),'a new view')
  assert.notEqual(viewport(),view)
  assert.equal(viewport().dataset.following,'true')
  fixture.end('revoked')
  await until(() => content().includes('Access was removed'),'terminal revocation')
  assert.equal(document.querySelector('[data-row]'),null)
  assert.equal(viewport(),null)
  assert.doesNotMatch(content(),/restore your place/)
})
