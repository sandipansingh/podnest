import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { Button } from '../../ui'
import { type Look, stateOf } from './server'

const looks: Record<Look, string> = {
  live: 'bg-live-bg text-live',
  building: 'bg-building-bg text-building',
  failed: 'bg-failed-bg text-failed',
  asleep: 'bg-asleep-bg text-asleep',
}

export function State({ status, checking }: { status: string; checking?: boolean }) {
  const { word, look } = stateOf(status, checking)
  return <span className={`shrink-0 rounded-sm px-2 py-0.5 ${looks[look]}`}>{word}</span>
}

/** Text to use on the server, with a button to copy it. */
export function Copy({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <div className="flex flex-wrap items-center gap-2">
      <code className="min-w-0 font-mono break-all select-all">{text}</code>
      {/* Browsers have no clipboard for pages without HTTPS. */}
      {navigator.clipboard && (
        <Button
          look="plain"
          aria-label={`Copy ${label}`}
          onBlur={() => setCopied(false)}
          onClick={() =>
            navigator.clipboard.writeText(text).then(
              () => setCopied(true),
              () => setCopied(false),
            )
          }
        >
          <span aria-live="polite">{copied ? 'Copied' : 'Copy'}</span>
        </Button>
      )}
    </div>
  )
}

export function Tabs() {
  const tabs = [
    ['/servers', 'Servers'],
    ['/servers/alerts', 'Alerts'],
    ['/servers/alert-places', 'Where alerts go'],
  ] as const
  return (
    <nav aria-label="Servers and alerts" className="flex flex-wrap gap-1">
      {tabs.map(([to, title]) => (
        <Link
          key={to}
          to={to}
          activeOptions={{ exact: true }}
          className="rounded-sm px-3 py-1.5 text-muted hover:text-text"
          activeProps={{ className: 'bg-selected text-text' }}
        >
          {title}
        </Link>
      ))}
    </nav>
  )
}

export function Buttons(props: {
  action: string
  disabled: boolean
  close: (() => void) | undefined
}) {
  return (
    <div className="flex gap-2">
      <Button type="submit" disabled={props.disabled}>
        {props.action}
      </Button>
      {props.close && (
        <Button look="plain" onClick={props.close}>
          Cancel
        </Button>
      )}
    </div>
  )
}
