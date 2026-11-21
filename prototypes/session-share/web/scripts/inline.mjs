import { readFile, writeFile } from 'node:fs/promises'
const directory = new URL('../dist/', import.meta.url)
const entry = new URL('index.html', directory)
let html = await readFile(entry, 'utf8')
const script = /<script type="module" crossorigin src="([^"]+)"><\/script>/
const css = /<link rel="stylesheet" crossorigin href="([^"]+)">/
const jsMatch = script.exec(html), cssMatch = css.exec(html)
if (!jsMatch || !cssMatch) throw new Error('expected one JS and one CSS asset')
const [js, styles] = await Promise.all([jsMatch, cssMatch].map(match => readFile(new URL(match[1], directory), 'utf8')))
html = html.replace(script, () => `<script type="module">${js.replace(/<\/script/gi, '<\\/script')}</script>`)
html = html.replace(css, () => `<style>${styles}</style>`)
html = html.replace('<meta charset="UTF-8" />', `<meta charset="UTF-8" /><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'none'; base-uri 'none'; form-action 'none';" />`)
await writeFile(new URL('ev-session-viewer.html', directory), html)
