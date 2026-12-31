import { Link } from '@tanstack/react-router'
import type { LucideIcon } from 'lucide-react'
import type { ReactNode } from 'react'

const row = 'flex gap-1 overflow-x-auto border-b border-line'
const tab =
  'flex shrink-0 items-center gap-2 border-b-2 px-3 py-2 -outline-offset-2 whitespace-nowrap'
const chosen = 'border-text text-text'
const other = 'cursor-pointer border-transparent text-muted hover:text-text'

/** Tabs that are pages with their own address. */
export function Tabs(props: {
  /** What a screen reader calls them, such as `Servers and alerts`. */
  label: string
  tabs: {
    to: string
    title: string
    icon?: LucideIcon
    /** For tabs that share an address and differ in what stands after the `?`. */
    search?: Record<string, string>
    active?: boolean
  }[]
  /** Something after them, such as a link to add one. */
  children?: ReactNode
}) {
  return (
    <nav aria-label={props.label} className={row}>
      {props.tabs.map(({ to, title, icon: Icon, search, active }) => (
        <Link
          key={`${to} ${title}`}
          to={to}
          search={search ?? {}}
          // What is not chosen has another search, so comparing it keeps that one inactive.
          activeOptions={{ exact: true, includeSearch: active === false }}
          className={tab}
          activeProps={{ className: chosen }}
          inactiveProps={{ className: other }}
        >
          {Icon && <Icon size={16} />}
          {title}
        </Link>
      ))}
      {props.children}
    </nav>
  )
}

/** Tabs that change a part of the page, such as the environment that the map shows. */
export function Choices<Id extends string>(props: {
  label: string
  choices: { id: Id; title: string; icon?: LucideIcon }[]
  chosen: Id
  choose: (id: Id) => void
  /** Something after them, such as a button for a new one. */
  children?: ReactNode
}) {
  return (
    <fieldset className={`min-w-0 ${row}`}>
      <legend className="sr-only">{props.label}</legend>
      {props.choices.map(({ id, title, icon: Icon }) => (
        <button
          key={id}
          type="button"
          aria-pressed={id === props.chosen}
          className={`${tab} ${id === props.chosen ? chosen : other}`}
          onClick={() => props.choose(id)}
        >
          {Icon && <Icon size={16} />}
          {title}
        </button>
      ))}
      {props.children}
    </fieldset>
  )
}
