import { createRoot } from 'react-dom/client'
import { App } from './App.tsx'
import './app.css'

const node = document.getElementById('root')
if (!node) throw new Error('EV viewer requires a root')
createRoot(node).render(<App />)
