import assert from 'node:assert/strict'
import { test } from 'node:test'
import { openGallery } from '../scripts/gallery-dom.mjs'
import { galleryWire, sceneNames } from '../src/gallery.ts'

test('gallery routes render real compiled viewer states without widening the wire', async () => {
  for (const scene of sceneNames) {
    const wire = galleryWire(scene)
    for (const tool of wire.rows.filter(row => row.kind === 'tool')) {
      assert.deepEqual(Object.keys(tool).sort(),['id','kind','order','phase','rev','tool','turn'])
    }
    const {document,wait,close} = await openGallery(scene)
    try {
      const content = () => document.querySelector('main').textContent
      const button = text => [...document.querySelectorAll('button')].find(node => node.textContent === text)
      const viewport = () => document.querySelector('.feed-scroll')
      assert.match(document.querySelector('.gallery-controls').textContent,/message excerpts/)
      assert.equal(document.querySelectorAll('input, textarea, form').length,0)
      const group = document.querySelector('.tool-batch')
      if (scene !== 'ended') {
        assert.equal(group.querySelectorAll('[data-tool-id]').length,3)
        assert.match(group.querySelector('summary').textContent,/3 tool actions1 failed/)
      }
      if (scene === 'batch') {
        assert.equal(group.open,false)
        assert.equal(document.querySelector('.code-pane'),null)
        group.querySelector('summary').click()
        // Happy DOM need not implement native summary activation; do not
        // claim pointer QA. The open attribute exports correctly.
      } else if (scene === 'expanded') {
        assert.equal(group.open,true)
        assert.equal(document.querySelector('details.command').open,true)
        assert.match(document.querySelector('pre[aria-label="Read-only terminal excerpt"]').textContent,/FAILED[\s\S]+row_45/)
        assert.match(document.querySelector('pre .added').textContent,/compatible_build/)
        assert.ok(document.querySelector('[aria-label="Copy diff"]'))
      } else if (scene === 'draft') {
        const view = viewport()
        assert.match(document.querySelector('.draft-flag').textContent,/Streaming/)
        assert.match(content(),/rerunning the resize check/)
        assert.equal(document.querySelector('[data-row="sample-answer"]'),null)
        button('Finalize draft').click()
        await wait(() => document.querySelector('[data-gallery-scene="final"]'),'finalized')
        assert.equal(viewport(),view,'durable commit retains this reader')
        assert.equal(document.querySelector('.draft-flag'),null)
        assert.equal(document.querySelectorAll('[data-row="sample-answer"]').length,1)
        assert.equal(document.querySelector('[data-applied-event]').textContent,'#0183')
      } else if (scene === 'final') {
        assert.equal(document.querySelector('.draft-flag'),null)
        assert.match(document.querySelector('[data-row="sample-answer"]').textContent,/follow-up run passed/)
      } else if (scene === 'history') {
        assert.equal(viewport().dataset.following,'false')
        assert.match(content(), /Before reconnect\n  Active row: 42\n  Offset: −27 px\n\nAfter reconnect/)
        button('Load earlier activity').click()
        await wait(() => document.querySelector('[data-row="sample-history-context"]'),'earlier page')
        assert.equal(document.querySelector('[data-applied-event]').textContent,'#0182')
        assert.equal(viewport().dataset.following,'false')
      } else {
        assert.equal(document.querySelector('[data-row]'),null)
        assert.equal(document.querySelector('.draft-flag'),null)
        assert.match(content(),/Sharing ended/)
      }
    } finally { await close() }
  }
})
