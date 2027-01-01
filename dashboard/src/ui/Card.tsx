import { Link } from '@tanstack/react-router'
import { Check } from 'lucide-react'
import { type ReactNode, useId } from 'react'

/** A part of a page: its title, buttons at the right, and what belongs to it. */
export function Section(props: {
  title: string
  about?: ReactNode
  actions?: ReactNode
  children: ReactNode
}) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex flex-col gap-3">
      <div className="flex min-h-9 flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div>
          <h2 id={id} className="font-medium">
            {props.title}
          </h2>
          {props.about && <p className="text-muted">{props.about}</p>}
        </div>
        {props.actions}
      </div>
      {props.children}
    </section>
  )
}

/** Cards side by side, as many as fit. */
export function Cards({ label, children }: { label?: string; children: ReactNode }) {
  return (
    <ul
      aria-label={label}
      className="cards grid grid-cols-[repeat(auto-fill,minmax(min(100%,20rem),1fr))] gap-4"
    >
      {children}
    </ul>
  )
}

/** A project, a server or a one-click service. The whole card opens its page. */
export function Card(props: {
  to: string
  title: string
  /** Before the title. See `Tile`. */
  icon?: ReactNode
  about?: ReactNode
  /** A small button at the top right. */
  action?: ReactNode
  /** The last line, such as `3 apps` and a status. */
  children?: ReactNode
}) {
  return (
    <li className="relative flex min-h-40 flex-col rounded-lg border border-line bg-raised p-5 shadow-card transition-[background-color,border-color,translate,scale] duration-200 ease-soft hover:border-line-strong hover:bg-selected motion-safe:hover:-translate-y-0.5 motion-safe:has-[a:active]:scale-[0.985]">
      <div className={`flex gap-3 ${props.about ? 'items-start' : 'items-center'}`}>
        {props.icon}
        <div className="min-w-0">
          <Link
            to={props.to}
            className="text-base font-semibold wrap-anywhere after:absolute after:inset-0"
          >
            {props.title}
          </Link>
          {props.about && <p className="text-muted wrap-anywhere">{props.about}</p>}
        </div>
        {/* Over the link, which covers the card. */}
        {props.action && <div className="relative z-1 ml-auto">{props.action}</div>}
      </div>
      {props.children && (
        <div className="mt-auto flex flex-wrap items-center justify-between gap-2 pt-4 text-muted">
          {props.children}
        </div>
      )}
    </li>
  )
}

/** The strip of facts on top of a page, such as status, how long, when, and who started it. */
export function Facts({ facts }: { facts: { title: string; value: ReactNode }[] }) {
  return (
    <dl className="grid grid-cols-2 gap-px overflow-hidden rounded-md border border-line bg-line md:flex">
      {facts.map(({ title, value }) => (
        <div
          key={title}
          className="min-w-0 bg-panel px-4 py-3 max-md:last:odd:col-span-2 md:flex-1"
        >
          <dt className="text-muted">{title}</dt>
          <dd className="truncate">{value}</dd>
        </div>
      ))}
    </dl>
  )
}

/** How much is used, as a thin bar. `text` says it in words, such as `1.2 of 4 GB`. */
export function Meter(props: { label: string; part: number; text: string }) {
  const part = Math.min(1, Math.max(0, props.part || 0))
  return (
    <div className="flex min-w-24 flex-col gap-1">
      <div className="flex justify-between gap-3">
        <span className="text-muted">{props.label}</span>
        <span className="tabular-nums">{props.text}</span>
      </div>
      <div aria-hidden="true" className="h-1 overflow-hidden rounded-full bg-selected">
        <div
          className="h-full origin-left bg-text motion-safe:transition-transform motion-safe:duration-500 motion-safe:ease-soft motion-safe:starting:scale-x-0"
          style={{ transform: `scaleX(${part})` }}
        />
      </div>
    </div>
  )
}

/** What is left to set up, in any order. */
export function Checklist(props: {
  title: string
  steps: { title: string; about?: string; done: boolean; to: string }[]
  /** For people who do not want to see it. */
  close?: ReactNode
}) {
  const done = props.steps.filter((step) => step.done).length
  return (
    <Section title={props.title} actions={props.close}>
      <Meter
        label="In any order"
        part={done / props.steps.length}
        text={`${done} of ${props.steps.length} done`}
      />
      <ul className="divide-y divide-line rounded-md border border-line bg-panel">
        {props.steps.map((step) => (
          <li key={step.title} className="relative flex items-start gap-3 px-4 py-3">
            <span
              className={`mt-0.5 grid size-4 shrink-0 place-items-center rounded-full border ${step.done ? 'border-text bg-text text-page' : 'border-line-strong'}`}
            >
              {step.done && <Check size={12} strokeWidth={3} />}
            </span>
            <div>
              {step.done ? (
                <p className="text-muted">
                  {step.title} <span className="sr-only">(done)</span>
                </p>
              ) : (
                <Link to={step.to} className="font-medium after:absolute after:inset-0">
                  {step.title}
                </Link>
              )}
              {step.about && !step.done && <p className="text-muted">{step.about}</p>}
            </div>
          </li>
        ))}
      </ul>
    </Section>
  )
}
