import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import type { Source } from './data'
import type { Status } from './words'

const looks = {
  live: 'bg-live-bg text-live',
  building: 'bg-building-bg text-building',
  failed: 'bg-failed-bg text-failed',
  asleep: 'bg-asleep-bg text-asleep',
}

export function StatusWord({ status }: { status: Status | undefined }) {
  return (
    status && <span className={`rounded-sm px-2 py-0.5 ${looks[status.look]}`}>{status.word}</span>
  )
}

export function Tabs() {
  const tabs = [
    ['/backups', 'Backups'],
    ['/backups/plans', 'Plans'],
    ['/backups/stores', 'Where they are kept'],
  ] as const
  return (
    <nav aria-label="Backups" className="flex flex-wrap gap-1">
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

export function List({ children }: { children: ReactNode }) {
  return <ul className="divide-y divide-line rounded-md border border-line bg-panel">{children}</ul>
}

/** One item of a `List`: what it is on the left, what can be done on the right. */
export function Item({ children, actions }: { children: ReactNode; actions?: ReactNode }) {
  return (
    <li className="flex flex-wrap items-start justify-between gap-3 px-4 py-3">
      <div className="flex min-w-0 grow flex-col gap-1 wrap-anywhere">{children}</div>
      {actions && <div className="flex flex-wrap gap-2">{actions}</div>}
    </li>
  )
}

export function Form(props: { label: string; submit: () => void; children: ReactNode }) {
  return (
    <form
      aria-label={props.label}
      className="flex max-w-md flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        props.submit()
      }}
    >
      {props.children}
    </form>
  )
}

/** The choices for what to back up. An empty value is Podnest itself. */
export function SourceOptions({ sources, podnest }: { sources: Source[]; podnest: boolean }) {
  const groups = [
    ['Databases', sources.filter(({ kind }) => kind === 'database')],
    ['Saved files of apps', sources.filter(({ kind }) => kind !== 'database')],
  ] as const
  return (
    <>
      {groups.map(
        ([label, items]) =>
          items.length > 0 && (
            <optgroup key={label} label={label}>
              {items.map((source) => (
                <option key={source.id} value={source.id}>
                  {source.label}
                </option>
              ))}
            </optgroup>
          ),
      )}
      {podnest && <option value="">Podnest itself</option>}
    </>
  )
}
