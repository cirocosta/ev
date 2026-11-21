import assert from 'node:assert/strict'
import { readdir } from 'node:fs/promises'
import { Window } from 'happy-dom'

let trial = 0
export async function openGallery(scene) {
  const dist = new URL('../dist/assets/',import.meta.url)
  const bundle = (await readdir(dist)).find(name => name.endsWith('.js'))
  assert.ok(bundle, 'run npm run build first')
  const browser = new Window({url:'https://fixture.invalid/?scenario=' + encodeURIComponent(scene)})
  const names = ['window','document','navigator','HTMLElement','HTMLIFrameElement','Element','Node','Event','MouseEvent','KeyboardEvent','MutationObserver','fetch']
  const globals = new Map(names.map(name => [name,Object.getOwnPropertyDescriptor(globalThis,name)]))
  const noFetch = () => { throw new Error('synthetic gallery must not fetch') }
  for (const name of names) {
    Object.defineProperty(globalThis,name,{value:name === 'window' ? browser : name === 'fetch' ? noFetch : browser[name],configurable:true})
  }
  const document = browser.document
  document.body.innerHTML = '<div id="root"></div>'
  const wait = async (predicate,label) => {
    for (let i=0;i<100;i++) {
      if (predicate()) return
      await new Promise(resolve => setTimeout(resolve,8))
    }
    assert.fail(label + ': ' + document.body.textContent.slice(0,320))
  }
  async function close() {
    await browser.happyDOM.close()
    for (const [name,descriptor] of globals) {
      if (descriptor) Object.defineProperty(globalThis,name,descriptor)
      else delete globalThis[name]
    }
  }
  try {
    await import(new URL(bundle + '?gallery-test=' + ++trial,dist))
    await wait(() => document.querySelector('[data-gallery-scene]')?.dataset.galleryScene === scene,'compiled gallery')
    return {document,wait,close}
  } catch (error) {
    await close()
    throw error
  }
}
