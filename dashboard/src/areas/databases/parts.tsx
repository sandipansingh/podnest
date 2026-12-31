import { type ReactNode, useId, useState } from 'react'
import { Button, Panel } from '../../ui'
import type { State } from './data'

/** A link that looks like the main button. */
export const linkButton = 'rounded-sm bg-button px-3 py-1.5 font-medium text-button-text'

const states: Record<State, [word: string, colors: string]> = {
  starting: ['Starting', 'bg-building-bg text-building'],
  downloading: ['Downloading', 'bg-building-bg text-building'],
  running: ['Running', 'bg-live-bg text-live'],
  stopped: ['Stopped', 'bg-asleep-bg text-asleep'],
  failed: ['Failed', 'bg-failed-bg text-failed'],
}

export function StateLabel({ state }: { state: State }) {
  const [word, colors] = states[state]
  return <span className={`rounded-sm px-2 py-0.5 ${colors}`}>{word}</span>
}

export function Part({ title, children }: { title: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex flex-col gap-3">
      <h2 id={id} className="font-medium">
        {title}
      </h2>
      <Panel>
        <div className="flex flex-col items-start gap-4">{children}</div>
      </Panel>
    </section>
  )
}

/** Values to copy, such as an address. Leaves out the empty ones. */
export function Values({
  of,
}: {
  of: [name: string, value: string | number | null | undefined][]
}) {
  return (
    <dl className="flex w-full flex-col gap-3">
      {of
        .filter(([, value]) => value !== null && value !== undefined && value !== '')
        .map(([name, value]) => (
          <div key={name} className="flex flex-wrap items-center gap-x-4 gap-y-1">
            <dt className="w-full shrink-0 text-muted md:w-32">{name}</dt>
            <dd className="flex min-w-0 flex-1 items-center justify-between gap-3">
              <span className="font-mono break-all select-all">{value}</span>
              <Copy name={name} value={String(value)} />
            </dd>
          </div>
        ))}
    </dl>
  )
}

function Copy({ name, value }: { name: string; value: string }) {
  const [copied, setCopied] = useState(false)
  // Browsers only allow it on a safe address (https). A click on the value selects all of it.
  if (!window.isSecureContext) return null
  return (
    <Button
      look="plain"
      aria-label={copied ? `${name} copied` : `Copy ${name}`}
      onClick={async () => {
        await navigator.clipboard.writeText(value)
        setCopied(true)
        setTimeout(() => setCopied(false), 2_000)
      }}
    >
      {copied ? 'Copied' : 'Copy'}
    </Button>
  )
}

/** What a change answers about a password. All of it can only be seen this once. */
type Once = { password?: string | null; connection_url?: string | null }

export const hasSecret = (made: Once) => Boolean(made.password || made.connection_url)

export function OnlyOnce({ made, children }: { made: Once; children?: ReactNode }) {
  return (
    <output className="flex w-full flex-col items-start gap-3">
      <p>Copy this now. Podnest does not show it again.</p>
      <Values
        of={[
          ['Password', made.password],
          ['Address for apps', made.connection_url],
        ]}
      />
      {children}
    </output>
  )
}

/** What a change says when a person has to approve it first. */
export function Waits() {
  return <output>This waits for approval. Nothing has changed yet.</output>
}
