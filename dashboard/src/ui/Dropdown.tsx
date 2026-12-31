// The field itself is a real `<select>`. Its menu cannot be one, as that would be the system's again.
/* oxlint-disable jsx-a11y/prefer-tag-over-role */
import { Check, ChevronDown } from 'lucide-react'
import {
  type ComponentProps,
  type CSSProperties,
  type KeyboardEvent,
  useEffect,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import { type Item, itemsOf, startingWith, stepFrom } from './choices'

type Props = ComponentProps<'select'> & {
  /** Classes for the place around it, such as its width. */
  place?: string
}

/**
 * A choice from a list, with our own menu in place of the system's. The field itself is still a
 * `<select>` with `<option>` and `<optgroup>`: forms, labels and screen readers know what it is.
 * Give it `box` or another look as `className`.
 */
export function Dropdown({ place = '', className = '', ...props }: Props) {
  const root = useRef<HTMLDivElement>(null)
  const [open, setOpen] = useState<{ items: Item[]; label: string; at: number }>()
  const field = () => root.current?.querySelector('select')

  const show = () => {
    const select = field()
    if (!select || select.matches(':disabled')) return
    const items = itemsOf(select)
    const at = items.findIndex(({ index, off }) => index === select.selectedIndex && !off)
    const label = select.labels?.[0]?.textContent ?? select.ariaLabel ?? ''
    setOpen({ items, label, at: at === -1 ? stepFrom(items, -1, 1) : at })
  }
  /** With `back`, the keyboard goes on from the field. A finger would open the system's menu there. */
  const close = (back: boolean) => {
    setOpen(undefined)
    if (back) field()?.focus()
  }
  const choose = (item: Item | undefined, back: boolean) => {
    const select = field()
    if (!item || item.off || !select) return
    close(back)
    if (select.selectedIndex === item.index) return
    select.selectedIndex = item.index
    // The page hears of it as if someone had used the system's menu.
    select.dispatchEvent(new Event('input', { bubbles: true }))
    select.dispatchEvent(new Event('change', { bubbles: true }))
  }

  return (
    <div
      ref={root}
      role="presentation"
      className={`group/dropdown relative min-w-0 ${place}`}
      // The field lets every click through to here, so that the system's menu never opens.
      onClick={(event) => {
        if (event.target instanceof HTMLSelectElement) return
        event.preventDefault()
        if (open) close(false)
        else show()
      }}
      onKeyDown={(event) => {
        if (open || !['ArrowDown', 'ArrowUp', ' ', 'Enter'].includes(event.key)) return
        event.preventDefault()
        show()
      }}
    >
      <select
        {...props}
        className={`pointer-events-none w-full appearance-none truncate pr-9 ${className}`}
      />
      <ChevronDown
        size={16}
        aria-hidden="true"
        className={`pointer-events-none absolute top-1/2 right-3 -translate-y-1/2 text-muted motion-safe:transition-transform ${open ? 'rotate-180' : ''}`}
      />
      {open && (
        <Menu
          {...open}
          root={root}
          move={(at) => setOpen({ ...open, at })}
          choose={choose}
          close={close}
        />
      )}
    </div>
  )
}

type MenuProps = {
  items: Item[]
  label: string
  at: number
  root: React.RefObject<HTMLDivElement | null>
  move: (at: number) => void
  choose: (item: Item | undefined, back: boolean) => void
  close: (back: boolean) => void
}

function Menu({ items, label, at, root, move, choose, close }: MenuProps) {
  const id = useId()
  const list = useRef<HTMLDivElement>(null)
  const typed = useRef({ text: '', time: 0 })
  const [where, setWhere] = useState<CSSProperties>({})

  useLayoutEffect(() => {
    const element = list.current
    if (!element) return
    // Above everything, also above the window it stands in, and never cut off by a table.
    element.showPopover()
    const lay = () => {
      const field = root.current?.getBoundingClientRect()
      if (field) setWhere(placeFor(field, element.scrollHeight + 2))
    }
    lay()
    element.focus({ preventScroll: true })
    window.addEventListener('scroll', lay, true)
    window.addEventListener('resize', lay)
    return () => {
      window.removeEventListener('scroll', lay, true)
      window.removeEventListener('resize', lay)
    }
  }, [root])

  const ready = where.maxHeight !== undefined
  useEffect(() => {
    if (ready)
      list.current?.querySelector(`[data-place="${at}"]`)?.scrollIntoView({ block: 'nearest' })
  }, [at, ready])

  const beside = useEffectEvent((event: PointerEvent) => {
    if (event.target instanceof Node && !root.current?.contains(event.target)) close(false)
  })
  useEffect(() => {
    document.addEventListener('pointerdown', beside, true)
    return () => document.removeEventListener('pointerdown', beside, true)
  }, [])

  const onKey = (event: KeyboardEvent) => {
    const { key } = event
    if (event.metaKey || event.ctrlKey) return
    // The field, or a window around it, must not hear of it.
    event.stopPropagation()
    if (key === 'Tab') return close(true)
    const now = event.timeStamp
    const word = now - typed.current.time < 700 ? typed.current.text : ''
    if (key.length === 1 && (key !== ' ' || word)) {
      // The same letter again goes on to the next one with it.
      const text = word === key ? key : word + key
      typed.current = { text, time: now }
      move(startingWith(items, at, text))
    } else if (key === 'ArrowDown') move(stepFrom(items, at, 1))
    else if (key === 'ArrowUp') move(stepFrom(items, at, -1))
    else if (key === 'Home') move(stepFrom(items, -1, 1))
    else if (key === 'End') move(stepFrom(items, items.length, -1))
    else if (key === 'Enter' || key === ' ') choose(items[at], true)
    else if (key === 'Escape') close(true)
    else return
    event.preventDefault()
  }

  return (
    <div
      ref={list}
      popover="manual"
      role="listbox"
      tabIndex={-1}
      aria-label={label}
      aria-activedescendant={at === -1 ? undefined : `${id}-${at}`}
      style={where}
      className="dropdown-menu fixed m-0 overflow-y-auto overscroll-contain rounded-lg border border-line-strong bg-raised p-1 text-left font-sans font-normal whitespace-normal text-text shadow-over outline-none"
      onKeyDown={onKey}
      onClick={(event) => {
        event.preventDefault()
        event.stopPropagation()
      }}
    >
      {items.length === 0 && <p className="px-2.5 py-2 text-muted">Nothing to choose from.</p>}
      {items.map((item, place) => (
        <div key={item.index} role="presentation">
          {item.title && (
            <p role="presentation" className="px-2.5 pt-2.5 pb-1 text-[12px] text-muted">
              {item.title}
            </p>
          )}
          {/* The keys are for the whole list, see above. */}
          {/* oxlint-disable-next-line jsx-a11y/click-events-have-key-events */}
          <div
            id={`${id}-${place}`}
            role="option"
            tabIndex={-1}
            aria-selected={isChosen(root.current, item)}
            aria-disabled={item.off || undefined}
            data-place={place}
            data-active={place === at || undefined}
            className={`flex min-h-9 items-center gap-3 rounded-md px-2.5 py-1.5 wrap-anywhere outline-none pointer-coarse:min-h-11 ${
              item.off ? 'text-muted' : 'cursor-pointer'
            } ${place === at ? 'bg-line-strong/60' : ''}`}
            onPointerMove={() => !item.off && place !== at && move(place)}
            onClick={(event) => {
              event.preventDefault()
              event.stopPropagation()
              choose(item, (event.nativeEvent as PointerEvent).pointerType === 'mouse')
            }}
          >
            <span className="min-w-0 flex-1">{item.text}</span>
            {isChosen(root.current, item) && !item.off && <Check size={16} className="shrink-0" />}
          </div>
        </div>
      ))}
    </div>
  )
}

const isChosen = (root: HTMLElement | null, { index }: Item) =>
  root?.querySelector('select')?.selectedIndex === index

/** Below the field, or above it where there is more room. Always inside the screen. */
function placeFor(field: DOMRect, height: number): CSSProperties {
  const [gap, edge] = [6, 8]
  const below = innerHeight - field.bottom - gap - edge
  const above = field.top - gap - edge
  const up = below < Math.min(height, 240) && above > below
  const maxHeight = Math.max(120, Math.min(360, up ? above : below))
  const width = Math.max(field.width, 160)
  return {
    left: Math.max(edge, Math.min(field.left, innerWidth - width - edge)),
    ...(up ? { bottom: innerHeight - field.top + gap } : { top: field.bottom + gap }),
    width,
    maxHeight,
  }
}
