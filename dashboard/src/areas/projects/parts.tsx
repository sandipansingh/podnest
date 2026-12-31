import { type ReactNode, useEffect, useRef } from 'react'
import { Button, Panel } from '../../ui'
import { Section } from '../../ui/Card'
import { useNow } from '../../ui/now'
import { Tile } from '../../ui/Tile'
import { fromNow } from './words'

/** Fields that belong together, in two columns where there is room for them. */
export function FieldGroup(props: { title: string; about?: string; children: ReactNode }) {
  return (
    <Section title={props.title} about={props.about}>
      <Panel>
        <div className="@container">
          <div className="grid items-start gap-x-8 gap-y-5 @xl:grid-cols-2">{props.children}</div>
        </div>
      </Panel>
    </Section>
  )
}

/** One choice of a few, as a card with its mark. It is a radio button, so the arrow keys work. */
export function Pick(props: {
  name: string
  title: string
  about: string
  mark: string
  checked: boolean
  choose: () => void
}) {
  return (
    <label className="relative flex cursor-pointer items-center gap-3 rounded-lg border border-line bg-raised p-5 shadow-card transition-colors hover:border-line-strong hover:bg-selected has-checked:border-text has-checked:bg-selected has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-text max-md:p-4">
      <input
        type="radio"
        name={props.name}
        aria-label={props.title}
        checked={props.checked}
        onChange={props.choose}
        className="absolute inset-0 cursor-pointer appearance-none rounded-lg outline-none"
      />
      <Tile of={[props.mark]} />
      <span className="min-w-0">
        <span className="block text-base font-semibold">{props.title}</span>
        <span className="block text-muted">{props.about}</span>
      </span>
    </label>
  )
}

/** The last part of a settings page. */
export function DeletePart(props: {
  title: string
  what: string
  action: string
  onClick: () => void
}) {
  return (
    <Section title={props.title}>
      <Panel>
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div>
            <p>{props.what}</p>
            <p className="text-muted">You can bring it back for 7 days.</p>
          </div>
          <Button look="plain" onClick={props.onClick}>
            {props.action}
          </Button>
        </div>
      </Panel>
    </Section>
  )
}

/** `2 days ago`, and the full date for a pointer. */
export function Time({ at }: { at: number }) {
  const now = useNow()
  return (
    <time dateTime={new Date(at).toISOString()} title={new Date(at).toLocaleString()}>
      {fromNow(at, now)}
    </time>
  )
}

/** Scrolls the row of tabs in it to the chosen one, which can be outside of a phone. */
export function ChosenInView({ chosen, children }: { chosen: string; children: ReactNode }) {
  const around = useRef<HTMLDivElement>(null)
  const last = useRef<string>(undefined)
  useEffect(() => {
    if (last.current === chosen) return
    last.current = chosen
    const tab = around.current?.querySelector<HTMLElement>('nav [aria-current="page"]')
    const row = tab?.closest('nav')
    if (!tab || !row) return
    const { left, width } = tab.getBoundingClientRect()
    const outer = row.getBoundingClientRect()
    row.scrollLeft += left + width / 2 - (outer.left + outer.width / 2)
  }, [chosen])
  return (
    <div ref={around} className="min-w-0">
      {children}
    </div>
  )
}
