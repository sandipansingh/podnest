import { Bell, BellRing, Check, Copy as CopyIcon, type LucideIcon, Server } from 'lucide-react'
import { type ReactNode, useId, useState } from 'react'
import { Button } from '../../ui'
import { Status } from '../../ui/Status'
import { Tabs as TabRow } from '../../ui/Tabs'
import { stateOf } from './server'

type StateProps = { status: string; checking?: boolean; quiet?: boolean; announce?: boolean }

export function State({ status, checking, quiet, announce }: StateProps) {
  const { word, look } = stateOf(status, checking)
  return (
    <Status look={look} quiet={quiet} announce={announce ? word : undefined}>
      {word}
    </Status>
  )
}

/** Text to use on the server, with a button to copy it. */
export function Copy({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <div className="flex items-start justify-between gap-3 rounded-md border border-line-strong/80 bg-page py-2 pr-2 pl-3">
      <code className="min-w-0 py-1 font-mono text-[13px] break-all select-all">{text}</code>
      {/* Browsers have no clipboard for pages without HTTPS. */}
      {navigator.clipboard && (
        <Button
          look="plain"
          className="shrink-0"
          aria-label={`Copy ${label}`}
          onBlur={() => setCopied(false)}
          onClick={() =>
            navigator.clipboard.writeText(text).then(
              () => setCopied(true),
              () => setCopied(false),
            )
          }
        >
          {copied ? <Check size={16} /> : <CopyIcon size={16} />}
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
      { to: '/servers', title: 'Servers', icon: Server },
      { to: '/servers/alerts', title: 'Alerts', icon: BellRing },
      { to: '/servers/alert-places', title: 'Where alerts go', icon: Bell },
    ]}
  />
)

type BoxProps = {
  title: string
  icon: LucideIcon
  /** Grey, beside the title. */
  about?: ReactNode
  /** At the end of the first line. */
  actions?: ReactNode
  className?: string
  children: ReactNode
}

/** A part of a server's page: its name on a lighter frame, and what it says inside. */
export function Box({ title, icon: Icon, about, actions, className = '', children }: BoxProps) {
  const id = useId()
  return (
    <section
      aria-labelledby={id}
      className={`flex min-w-0 flex-col rounded-lg border border-line bg-raised p-1.5 shadow-card ${className}`}
    >
      <div className="flex min-h-11 flex-wrap items-center gap-x-3 gap-y-1 px-3.5 py-1">
        <Icon size={16} className="shrink-0 text-muted" />
        <h2 id={id} className="font-semibold">
          {title}
        </h2>
        {about && <div className="min-w-0 text-muted">{about}</div>}
        {actions && <div className="ml-auto flex items-center gap-2">{actions}</div>}
      </div>
      <div className="flex-1 rounded-md border border-line bg-panel p-5 max-md:p-4">{children}</div>
    </section>
  )
}

/** Name and value pairs, as many beside each other as fit. */
export function Details(props: {
  items: { title: string; value: ReactNode; /** Has a line for itself. */ long?: boolean }[]
}) {
  return (
    <dl className="grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-x-6 gap-y-5">
      {props.items.map(({ title, value, long }) => (
        <div key={title} className={`min-w-0 ${long ? 'col-span-full' : ''}`}>
          <dt className="text-muted">{title}</dt>
          <dd className="mt-0.5 font-medium wrap-anywhere">{value}</dd>
        </div>
      ))}
    </dl>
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
