import { Link, useLocation } from '@tanstack/react-router'
import type { LucideIcon } from 'lucide-react'
import { type ReactNode, useEffect, useRef } from 'react'

const line = 'flex gap-1 overflow-x-auto border-b border-line'
// The filled part and the line below it are apart, as the line belongs to the row.
const tab =
  'relative mb-1.5 flex h-9 shrink-0 items-center gap-2 rounded-md px-3 font-medium whitespace-nowrap -outline-offset-2 transition-colors'
const chosen =
  'bg-selected text-text after:absolute after:inset-x-0 after:-bottom-1.5 after:h-0.5 after:bg-text'
const other = 'cursor-pointer text-muted hover:bg-raised hover:text-text'

/** Tabs that are pages with their own address. The chosen one scrolls into view, as phones show only some. */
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
  const row = useRef<HTMLElement>(null)
  const address = useLocation({ select: ({ href }) => href })
  const before = useRef<string>(undefined)
  useEffect(() => {
    // Someone who scrolls the row keeps their place until another tab is chosen.
    if (before.current === address) return
    before.current = address
    const current = row.current?.querySelector<HTMLElement>('[aria-current="page"]')
    if (!row.current || !current) return
    // Not `scrollIntoView`, which moves the page too.
    const [outer, inner] = [row.current.getBoundingClientRect(), current.getBoundingClientRect()]
    row.current.scrollLeft += inner.left + inner.width / 2 - (outer.left + outer.width / 2)
  }, [address])
  return (
    <nav
      ref={row}
      aria-label={props.label}
      className={`-mx-6 px-6 max-md:-mx-4 max-md:px-4 ${line}`}
    >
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
          <span className="first-letter:uppercase inline-block">{title}</span>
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
    <fieldset className={`min-w-0 ${line}`}>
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
          <span className="first-letter:uppercase inline-block">{title}</span>
        </button>
      ))}
      {props.children}
    </fieldset>
  )
}
