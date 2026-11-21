import { useRef, useState } from 'react'
import { CopyIcon } from './icons.tsx'
import { Button } from './ui/button.tsx'

export function CopyExcerpt({text, kind}: {text: string; kind: 'diff' | 'terminal'}) {
  const [feedback, setFeedback] = useState<'ready' | 'copied' | 'failed'>('ready')
  const serial = useRef(0)
  const label = kind === 'diff' ? 'Copy diff' : 'Copy terminal excerpt'

  async function copy() {
    const attempt = ++serial.current
    let result: typeof feedback
    try {
      if (!navigator.clipboard) throw new Error('Clipboard unavailable')
      await navigator.clipboard.writeText(text)
      result = 'copied'
    } catch {
      result = 'failed'
    }
    if (serial.current === attempt) setFeedback(result)
  }

  return <span className="copy-excerpt">
    <Button type="button" variant="ghost" size="sm" className="copy-excerpt-button"
      onClick={copy} aria-label={label} title={label}>
      <CopyIcon aria-hidden="true"/>{feedback === 'copied' ? 'Copied' : 'Copy'}
    </Button>
    <span role="status" className={feedback === 'failed' ? 'copy-unavailable' : 'sr-only'}>
      {feedback === 'copied' ? 'Copied to clipboard' : feedback === 'failed' ? 'Select text to copy' : ''}
    </span>
  </span>
}
