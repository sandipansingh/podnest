import { Check, Copy as CopyIcon } from 'lucide-react'
import { useState } from 'react'
import { Button } from '../../ui'

/** Text to use somewhere else, in a box with a button to copy it. */
export function Copy({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false)
  const Icon = copied ? Check : CopyIcon
  return (
    <div className="flex min-h-10 w-full items-center justify-between gap-3 rounded-md border border-line bg-page py-1 pr-1 pl-3">
      <code className="min-w-0 font-mono text-[13px] wrap-anywhere select-all">{text}</code>
      {/* Browsers have no clipboard for pages without HTTPS. A click on the text selects it. */}
      {navigator.clipboard && (
        <Button
          look="plain"
          className="shrink-0"
          aria-label={`Copy ${label}`}
          onClick={async () => {
            await navigator.clipboard.writeText(text).then(
              () => setCopied(true),
              () => setCopied(false),
            )
          }}
          onBlur={() => setCopied(false)}
        >
          <Icon size={16} />
          <span aria-live="polite">{copied ? 'Copied' : 'Copy'}</span>
        </Button>
      )}
    </div>
  )
}
