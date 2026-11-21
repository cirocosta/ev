import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { openGallery } from './gallery-dom.mjs'

const out = new URL('../dist/gallery/',import.meta.url)
const standalone = await readFile(new URL('../dist/ev-session-viewer.html',import.meta.url),'utf8')
const styles = standalone.match(/<!-- IBM Plex license[\s\S]+?<\/style>/)?.[0]
if (!styles) throw new Error('run npm run build && node scripts/inline.mjs first')
await mkdir(out,{recursive:true})
// Stable serverless markup from the actual compiled Viewer, without fixtures
// rerendering while a screenshot is taken. No browser pixels are claimed.
for (const [index,scene] of ['batch','expanded','draft','final','history','ended'].entries()) {
  const view = await openGallery(scene)
  try {
    const root = view.document.getElementById('root')
    const markup = root.innerHTML
    const html = `<!doctype html><html lang="en" class="gallery-export"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; font-src data:; connect-src 'none'; base-uri 'none'; form-action 'none'">
<title>EV synthetic viewer · ${scene}</title>
${styles}
<style>
/* Exports show the approved dark appearance. Camera fit only: never crop the
   transcript when using a renderer that omits DOM scrolling. */
:root:root { --background:#1b1a19; --side:#161514; --raised:#242321; --foreground:#e8e6e1; --second:#a6a299; --faint:#7a766f; --line:#2f2d2a; --edge:#3d3b37; --fill:#292826; --select:#32312f; --blue:#8ab4f8; --red:#ee8f86; --amber:#dca55c; --on:#1b1a19; --diff-add:#263029; --diff-remove:#302524; color-scheme:dark; }
.gallery-export .shell { min-height:100vh; height:auto; }
.gallery-export .feed-scroll { overflow:visible; }
.gallery-export .viewer, .gallery-export .activity { flex:1 0 auto; }
</style></head><body><div id="root">${markup}</div></body></html>\n`
    const name = String(index+1).padStart(2,'0') + '-' + scene + '.html'
    await writeFile(new URL(name,out),html)
    console.log(name, Buffer.byteLength(html) + ' B')
  } finally { await view.close() }
}
