// A `<dialog>` cannot also be a popover that leaves the page usable in every browser.
/* oxlint-disable jsx-a11y/prefer-tag-over-role */
import { CalendarDays, ChevronLeft, ChevronRight } from 'lucide-react'
import { type KeyboardEvent, useEffect, useEffectEvent, useRef, useState } from 'react'
import { useBelow } from './below'
import * as calendar from './calendar'

type Props = {
  label: string
  /** Such as `2026-12-31`, or empty. */
  value: string
  choose: (day: string) => void
  /** The first and the last day that can be chosen. */
  min?: string
  max?: string
  /** What stands there without a day. */
  empty?: string
}

/** A day, with our own calendar in place of the browser's. */
export function DayField({ label, value, choose, min, max, empty = 'Any day' }: Props) {
  const root = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState(false)
  const close = (back: boolean) => {
    setOpen(false)
    if (back) root.current?.querySelector('button')?.focus()
  }
  return (
    <div ref={root} className="relative min-w-0 flex-1">
      <button
        type="button"
        aria-label={`${label}: ${value ? calendar.longDay(value) : empty}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        className={`flex h-9 w-full min-w-36 cursor-pointer items-center justify-between gap-3 rounded-sm border border-line px-2.5 whitespace-nowrap transition-colors hover:border-line-strong max-md:min-w-0 pointer-coarse:text-[16px] ${open ? 'bg-raised' : 'bg-panel'} ${value ? 'text-text' : 'text-muted'}`}
        onClick={() => setOpen(!open)}
      >
        {value ? calendar.shortDay(value) : empty}
        <CalendarDays size={16} aria-hidden="true" className="shrink-0 text-muted" />
      </button>
      {open && (
        <Calendar
          {...{ label, value, min, max, root, close }}
          choose={(day) => {
            close(true)
            choose(day)
          }}
        />
      )}
    </div>
  )
}

type CalendarProps = Omit<Props, 'empty'> & {
  root: React.RefObject<HTMLDivElement | null>
  close: (back: boolean) => void
}

const quiet =
  'cursor-pointer rounded-md px-2 text-muted hover:bg-line-strong/40 hover:text-text disabled:pointer-events-none disabled:opacity-40'

function Calendar({ label, value, choose, min, max, root, close }: CalendarProps) {
  const menu = useRef<HTMLDivElement>(null)
  const where = useBelow(root, menu, 288)
  const [start] = useState(calendar.weekStart)
  const [today] = useState(calendar.today)
  const nearest = (day: string) => {
    if (min && day < min) return min
    return max && day > max ? max : day
  }
  const [at, setAt] = useState(() => nearest(value || today))
  const days = calendar.monthOf(at, start)
  // The arrows of the head keep the keyboard, the keys of the days take it along.
  const [follow, setFollow] = useState(true)
  const go = (day: string, along: boolean) => {
    setFollow(along)
    setAt(nearest(day))
  }

  const ready = where.maxHeight !== undefined
  useEffect(() => {
    if (ready && follow) menu.current?.querySelector<HTMLElement>(`[data-day="${at}"]`)?.focus()
  }, [at, follow, ready])

  const beside = useEffectEvent((event: PointerEvent) => {
    if (event.target instanceof Node && !root.current?.contains(event.target)) close(false)
  })
  useEffect(() => {
    document.addEventListener('pointerdown', beside, true)
    return () => document.removeEventListener('pointerdown', beside, true)
  }, [])

  const onKey = (event: KeyboardEvent) => {
    if (event.key === 'Escape') {
      // Only the calendar closes, not a window around it.
      event.stopPropagation()
      event.preventDefault()
      return close(true)
    }
    if (!(event.target instanceof HTMLElement) || !event.target.dataset.day) return
    const next = calendar.moved(at, event.key, start)
    if (!next) return
    event.preventDefault()
    go(next, true)
  }
  const month = at.slice(0, 7)
  const before = calendar.plusDays(`${month}-01`, -1)
  const after = calendar.plusMonths(`${month}-01`, 1)

  return (
    // Escape closes it from everywhere inside.
    // oxlint-disable-next-line jsx-a11y/no-noninteractive-element-interactions
    <div
      ref={menu}
      popover="manual"
      role="dialog"
      aria-label={label}
      style={where}
      className="dropdown-menu fixed m-0 overflow-y-auto overscroll-contain rounded-lg border border-line-strong bg-raised p-3 text-text shadow-over"
      onKeyDown={onKey}
      onBlur={(event) => {
        // Someone went on with Tab.
        const next = event.relatedTarget
        if (next && !root.current?.contains(next)) close(false)
      }}
    >
      <div className="mb-2 flex items-center">
        <p aria-live="polite" className="flex-1 pl-2 font-medium">
          {calendar.monthName(at)}
        </p>
        <button
          type="button"
          aria-label="Month before"
          className={`grid size-9 place-items-center ${quiet}`}
          disabled={!calendar.inside(before, min)}
          onClick={() => go(calendar.plusMonths(at, -1), false)}
        >
          <ChevronLeft size={16} />
        </button>
        <button
          type="button"
          aria-label="Next month"
          className={`grid size-9 place-items-center ${quiet}`}
          disabled={!calendar.inside(after, '', max)}
          onClick={() => go(calendar.plusMonths(at, 1), false)}
        >
          <ChevronRight size={16} />
        </button>
      </div>
      <div className="grid grid-cols-7 text-center">
        {days.slice(0, 7).map((day) => (
          <span key={day} aria-hidden="true" className="pb-1 text-[12px] text-muted">
            {calendar.weekday(day).slice(0, 2)}
          </span>
        ))}
        {days.map((day) => (
          <button
            key={day}
            type="button"
            data-day={day}
            tabIndex={day === at ? 0 : -1}
            aria-label={calendar.longDay(day)}
            aria-pressed={day === value}
            aria-current={day === today ? 'date' : undefined}
            disabled={!calendar.inside(day, min, max)}
            className={`relative h-9 cursor-pointer rounded-md tabular-nums disabled:cursor-default disabled:opacity-30 ${dayLook(day, value, month)}`}
            onClick={() => choose(day)}
          >
            {Number(day.slice(8))}
            {day === today && (
              <span
                aria-hidden="true"
                className="absolute inset-x-0 bottom-1 mx-auto size-1 rounded-full bg-current"
              />
            )}
          </button>
        ))}
      </div>
      <div className="mt-2 flex justify-between border-t border-line pt-2">
        <button
          type="button"
          className={`h-9 ${quiet}`}
          disabled={!calendar.inside(today, min, max)}
          onClick={() => choose(today)}
        >
          Today
        </button>
        {value && (
          <button type="button" className={`h-9 ${quiet}`} onClick={() => choose('')}>
            Clear
          </button>
        )}
      </div>
    </div>
  )
}

function dayLook(day: string, value: string, month: string) {
  if (day === value) return 'bg-button font-medium text-button-text'
  return `enabled:hover:bg-line-strong/60 ${day.startsWith(month) ? '' : 'text-muted'}`
}
