import { Link } from '@tanstack/react-router'
import { ChevronLeft, ChevronRight, type LucideIcon } from 'lucide-react'
import { type ReactNode, type RefObject, useEffect, useRef, useState } from 'react'
import { useSlide } from './slide'

const side =
  'absolute top-0 grid h-9 w-14 cursor-pointer place-items-center from-page from-60% to-transparent text-muted -outline-offset-2 hover:text-text'
// The filled part and the line below it are apart, as the line belongs to the row.
const tab =
  'relative mb-1.5 flex h-9 shrink-0 items-center gap-2 rounded-md px-3 font-medium whitespace-nowrap -outline-offset-2 transition-colors'
const chosen =
  'bg-selected text-text after:absolute after:inset-x-0 after:-bottom-1.5 after:h-0.5 after:origin-top-left after:bg-text'
const other = 'cursor-pointer text-muted hover:bg-raised hover:text-text'

type RowProps = {
  row: RefObject<HTMLDivElement | null>
  /** Space at both ends, for a row that is as wide as the page. */
  edge?: string
  children: ReactNode
}

/** The row of the tabs. Where some do not fit, a button on that side brings them into view. */
function Row({ row, edge = '', children }: RowProps) {
  const [hidden, setHidden] = useState({ before: false, after: false })
  useEffect(() => {
    const it = row.current
    if (!it) return
    const look = () => {
      const before = it.scrollLeft > 1
      const after = it.scrollLeft + it.clientWidth < it.scrollWidth - 1
      setHidden((old) => (old.before === before && old.after === after ? old : { before, after }))
    }
    const sizes = new ResizeObserver(look)
    sizes.observe(it)
    // A tab can come later, such as one that needs a permission.
    const tabs = new MutationObserver(look)
    tabs.observe(it, { childList: true, subtree: true, characterData: true })
    it.addEventListener('scroll', look, { passive: true })
    return () => {
      sizes.disconnect()
      tabs.disconnect()
      it.removeEventListener('scroll', look)
    }
  }, [row])
  const move = (way: 1 | -1) => {
    const width = row.current?.clientWidth ?? 0
    row.current?.scrollBy({ left: way * width * 0.7 })
  }
  return (
    <div className="relative">
      <div
        ref={row}
        className={`flex gap-1 overflow-x-auto border-b border-line [scrollbar-width:none] ${edge}`}
      >
        {children}
      </div>
      {hidden.before && (
        <button
          type="button"
          aria-label="Show the tabs before"
          className={`left-0 pr-4 bg-linear-to-r ${side}`}
          onClick={() => move(-1)}
        >
          <ChevronLeft size={18} />
        </button>
      )}
      {hidden.after && (
        <button
          type="button"
          aria-label="Show the next tabs"
          className={`right-0 pl-4 bg-linear-to-l ${side}`}
          onClick={() => move(1)}
        >
          <ChevronRight size={18} />
        </button>
      )}
    </div>
  )
}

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
  const row = useRef<HTMLDivElement>(null)
  useSlide(row, props.label, '::after')
  useEffect(() => {
    const it = row.current
    if (!it) return
    let before: Element | undefined
    const follow = () => {
      const current = it.querySelector('[aria-current="page"]')
      // Someone who scrolls the row keeps their place until another tab is chosen.
      if (!current || current === before) return
      before = current
      // Not `scrollIntoView`, which moves the page too.
      const [outer, inner] = [it.getBoundingClientRect(), current.getBoundingClientRect()]
      it.scrollLeft += inner.left + inner.width / 2 - (outer.left + outer.width / 2)
    }
    // Also when the row gets narrower, such as after turning a phone. Watching starts with a call.
    const sizes = new ResizeObserver(() => {
      before = undefined
      follow()
    })
    sizes.observe(it)
    // The address changes a moment before the mark on the tab does, so this waits for the mark.
    const marks = new MutationObserver(follow)
    marks.observe(it, { childList: true, subtree: true, attributeFilter: ['aria-current'] })
    return () => {
      sizes.disconnect()
      marks.disconnect()
    }
  }, [])
  return (
    <nav aria-label={props.label} className="-mx-6 max-md:-mx-4">
      <Row row={row} edge="px-6 max-md:px-4">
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
      </Row>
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
  const row = useRef<HTMLDivElement>(null)
  useSlide(row, props.label, '::after')
  return (
    <fieldset className="min-w-0">
      <legend className="sr-only">{props.label}</legend>
      <Row row={row}>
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
      </Row>
    </fieldset>
  )
}
