import { realpathSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { defineConfig, searchForWorkspaceRoot } from 'vite'
import tailwindcss from '@tailwindcss/vite'

const local = path => realpathSync(fileURLToPath(new URL(path, import.meta.url)))

export default defineConfig({
  server: { fs: { allow: [searchForWorkspaceRoot(process.cwd()), local('../contract/src'), local('../../../crates/ev-fonts/fonts')] } },
  base: './',
  plugins: [tailwindcss()],
  build: { target: 'es2022', cssCodeSplit: false, modulePreload: { polyfill: false } },
})
