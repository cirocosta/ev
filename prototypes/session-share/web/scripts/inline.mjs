import { readFile, writeFile } from 'node:fs/promises'
const directory = new URL('../dist/', import.meta.url)
const entry = new URL('index.html', directory)
let html = await readFile(entry, 'utf8')
const script = /<script type="module" crossorigin src="([^"]+)"><\/script>/
const css = /<link rel="stylesheet" crossorigin href="([^"]+)">/
const jsMatch = script.exec(html), cssMatch = css.exec(html)
if (!jsMatch || !cssMatch) throw new Error('expected one JS and one CSS asset')
const [js, cssText] = await Promise.all([jsMatch, cssMatch].map(match => readFile(new URL(match[1], directory), 'utf8')))
html = html.replace(script, () => `<script type="module">${js.replace(/<\/script/gi, '<\\/script')}</script>`)
// Vite writes the real repo fonts next to the CSS. The offline artifact
// embeds those same bytes and their OFL notice, and loads no remote font.
const font = /url\((['"]?)(\.\/[A-Za-z0-9_-]+\.ttf)\1\)/g
const fontUrls = [...cssText.matchAll(font)]
if (fontUrls.length !== 4) throw new Error('expected the four EV font files')
const sources = new Map(await Promise.all(fontUrls.map(async match => [match[0], (await readFile(new URL(match[2], new URL(cssMatch[1], directory)))).toString('base64')])))
const styles = cssText.replace(font, matched => 'url(data:font/ttf;base64,' + sources.get(matched) + ')')
const license = await readFile(new URL('../../../../crates/ev-fonts/fonts/OFL.txt', import.meta.url), 'utf8')
html = html.replace(css, () => `<!-- IBM Plex license\n${license.replaceAll('--', '—')}\n-->\n<style>${styles}</style>`)
html = html.replace('<meta charset="UTF-8" />', `<meta charset="UTF-8" /><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; font-src data:; connect-src 'none'; base-uri 'none'; form-action 'none';" />`)
await writeFile(new URL('ev-session-viewer.html', directory), html)
