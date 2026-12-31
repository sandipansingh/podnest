// The field is a real `<input>`. Its list cannot be a `datalist`, as that opens the browser's own.
/* oxlint-disable jsx-a11y/prefer-tag-over-role */
import { type ComponentProps, useEffect, useId, useRef, useState } from 'react'
import { useBelow } from './below'
import { matching } from './suggestions'

type Props = ComponentProps<'input'> & {
  /** What may be typed here. Anything else can be typed too. */
  suggestions: string[]
}

/** A text field that helps to find a name. In a form, use `Field` with `suggestions`. */
export function Suggest({ suggestions, onKeyDown, ...props }: Props) {
  const id = useId()
  const root = useRef<HTMLDivElement>(null)
  // `typed` is what to look for: nothing, if it was only opened.
  const [open, setOpen] = useState<{ typed: string; at: number; now: string }>()
  const field = () => root.current?.querySelector('input')

  const show = (typed: string, at: number) => setOpen({ typed, at, now: field()?.value ?? '' })

  const found = open ? matching(suggestions, open.typed) : []
  const at = open?.at ?? -1
  // Nothing helps any more once the whole name stands there.
  const shown = found.length > 0 && !(found.length === 1 && found[0] === open?.typed)

  const choose = (name: string | undefined) => {
    const input = field()
    setOpen(undefined)
    if (!input || name === undefined) return
    // The page hears of it as if someone had typed it.
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input, name)
    input.dispatchEvent(new Event('input', { bubbles: true }))
    setOpen(undefined)
  }

  return (
    <div
      ref={root}
      role="presentation"
      className="relative min-w-0"
      onInput={() => show(field()?.value ?? '', -1)}
      onClick={(event) => {
        if (event.target === field() && !open && !field()?.matches(':disabled, :read-only'))
          show('', -1)
      }}
      onBlur={() => setOpen(undefined)}
    >
      <input
        autoComplete="off"
        {...props}
        role="combobox"
        aria-expanded={shown}
        aria-controls={shown ? id : undefined}
        aria-autocomplete="list"
        aria-activedescendant={shown && at >= 0 ? `${id}-${at}` : undefined}
        onKeyDown={(event) => {
          onKeyDown?.(event)
          const { key } = event
          if (!shown) {
            if (key !== 'ArrowDown') return
            show('', 0)
          } else if (key === 'ArrowDown') {
            show(open?.typed ?? '', Math.min(at + 1, found.length - 1))
          } else if (key === 'ArrowUp') {
            show(open?.typed ?? '', Math.max(at - 1, -1))
          } else if (key === 'Enter' && at >= 0) choose(found[at])
          else if (key === 'Escape') {
            // Only the list closes, not the window around it.
            event.stopPropagation()
            setOpen(undefined)
          } else return
          event.preventDefault()
        }}
      />
      {shown && <Names id={id} names={found} at={at} now={open?.now} root={root} choose={choose} />}
    </div>
  )
}

type NamesProps = {
  id: string
  names: string[]
  at: number
  /** What stands in the field. */
  now?: string
  root: React.RefObject<HTMLDivElement | null>
  choose: (name: string) => void
}

function Names({ id, names, at, now, root, choose }: NamesProps) {
  const list = useRef<HTMLDivElement>(null)
  const where = useBelow(root, list)
  const ready = where.maxHeight !== undefined
  useEffect(() => {
    if (!ready) return
    const line = at >= 0 ? `[id="${id}-${at}"]` : '[aria-selected="true"]'
    list.current?.querySelector(line)?.scrollIntoView({ block: 'nearest' })
  }, [id, at, ready])
  return (
    <div
      ref={list}
      id={id}
      popover="manual"
      role="listbox"
      tabIndex={-1}
      aria-label="Suggestions"
      style={where}
      className="dropdown-menu fixed m-0 overflow-y-auto overscroll-contain rounded-lg border border-line-strong bg-raised p-1 text-text shadow-over"
      // The field stays in use, so that one can go on typing.
      onMouseDown={(event) => event.preventDefault()}
    >
      {names.map((name, place) => (
        // The keys are for the field, see above.
        // oxlint-disable-next-line jsx-a11y/click-events-have-key-events
        <div
          key={name}
          id={`${id}-${place}`}
          role="option"
          tabIndex={-1}
          aria-selected={name === now}
          data-active={place === at || undefined}
          className={`flex min-h-9 cursor-pointer items-center rounded-md px-2.5 py-1.5 wrap-anywhere hover:bg-line-strong/40 pointer-coarse:min-h-11 ${
            place === at ? 'bg-line-strong/60' : ''
          }`}
          onClick={() => choose(name)}
        >
          {name}
        </div>
      ))}
    </div>
  )
}
