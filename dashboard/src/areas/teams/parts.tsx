import { type ReactNode, useId, useState } from 'react'
import { Button } from '../../ui'

/** A part of a screen, with its title and maybe a button that opens something. */
export function Section(props: { title: string; actions?: ReactNode; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex flex-col gap-3">
      <div className="flex min-h-9 flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <h2 id={id} className="font-medium">
          {props.title}
        </h2>
        {props.actions}
      </div>
      {props.children}
    </section>
  )
}

export function List({ children }: { children: ReactNode }) {
  return <ul className="divide-y divide-line rounded-md border border-line bg-panel">{children}</ul>
}

/** Text to take along, such as an address for somebody else's settings page. */
export function Copy({ label, text }: { label: string; text: string }) {
  const [copied, setCopied] = useState<boolean>()
  const id = useId()
  // The browser refuses without https, and then people select the text themselves.
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text)
      setCopied(true)
    } catch {
      setCopied(false)
    }
  }
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={id}>{label}</label>
      <div className="flex gap-2">
        <input
          id={id}
          readOnly
          value={text}
          onFocus={(event) => event.currentTarget.select()}
          className="min-w-0 flex-1 rounded-sm border border-line-strong bg-panel px-3 py-1.5 font-mono"
        />
        <Button look="plain" aria-label={`Copy: ${label}`} onClick={copy}>
          Copy
        </Button>
      </div>
      <output className="text-muted">
        {copied === true && 'Copied.'}
        {copied === false && 'Your browser did not allow it. Select the text and copy it.'}
      </output>
    </div>
  )
}

/** Something that is shown only once. It stays until the person closes it. */
export function OnlyOnce(props: {
  title: string
  label: string
  secret: string
  children: ReactNode
  close: () => void
}) {
  return (
    <Section title={props.title}>
      <div className="flex flex-col gap-4 rounded-md border border-line-strong bg-panel p-4">
        {props.children}
        <Copy label={props.label} text={props.secret} />
        <Button className="self-start" onClick={props.close}>
          I saved it
        </Button>
      </div>
    </Section>
  )
}

export const day = (at: number) =>
  new Date(at).toLocaleDateString(undefined, { dateStyle: 'medium' })

export const time = (at: number) =>
  new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
