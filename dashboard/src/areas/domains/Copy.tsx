import { useState } from 'react'
import { Button } from '../../ui'

/** Text to use somewhere else, with a button to copy it. */
export function Copy({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <span className="flex flex-wrap items-center gap-2">
      <code className="font-mono break-all select-all">{text}</code>
      {/* Browsers have no clipboard for pages without HTTPS. */}
      {navigator.clipboard && (
        <Button
          look="plain"
          aria-label={`Copy ${label}`}
          onClick={async () => {
            await navigator.clipboard.writeText(text).then(
              () => setCopied(true),
              () => setCopied(false),
            )
          }}
          onBlur={() => setCopied(false)}
        >
          <span aria-live="polite">{copied ? 'Copied' : 'Copy'}</span>
        </Button>
      )}
    </span>
  )
}
