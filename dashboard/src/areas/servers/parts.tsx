import { useState } from 'react'
import { Button } from '../../ui'
import { Tabs as TabRow } from '../../ui/Tabs'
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

export const Tabs = () => (
  <TabRow
    label="Servers and alerts"
    tabs={[
      { to: '/servers', title: 'Servers' },
      { to: '/servers/alerts', title: 'Alerts' },
      { to: '/servers/alert-places', title: 'Where alerts go' },
    ]}
  />
)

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
