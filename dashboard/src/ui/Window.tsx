import { X } from 'lucide-react'
import { type ReactNode, useEffect, useEffectEvent, useId, useRef, useState } from 'react'
import { Button } from '.'
import { useModal } from './modal'
import { useTyped } from './typed'

type WindowProps = {
  title: string
  close: () => void
  /** `wide` has room for steps, tabs or a DNS record. */
  wide?: boolean
  children: ReactNode
}

/**
 * A window over the page. Show it only while it is open. Escape asks before typed text is lost.
 * `close` closes it at once, for a button such as Cancel and after saving.
 */
export function Window({ title, close, wide, children }: WindowProps) {
  const [asks, setAsks] = useState(false)
  const place = useRef<HTMLDialogElement>(null)
  const typed = useTyped(place)
  const dialog = useModal(place, () => (typed() ? setAsks(true) : close()))
  const id = useId()
  return (
    <dialog
      {...dialog}
      aria-labelledby={id}
      className={`window m-auto w-[calc(100%-2rem)] rounded-lg border border-line-strong bg-panel p-6 whitespace-normal text-text shadow-over backdrop:bg-page/70 backdrop:backdrop-blur-[2px] ${wide ? 'max-w-2xl' : 'max-w-md'}`}
    >
      <div className="flex flex-col gap-4">
        <h2 id={id} className="text-lg font-medium wrap-anywhere">
          {title}
        </h2>
        {children}
      </div>
      {asks && <KeepTyped keep={() => setAsks(false)} close={close} />}
    </dialog>
  )
}

type KeepTypedProps = {
  keep: () => void
  close: () => void
  /** It is a page or a tab that somebody leaves, not a window. */
  leaves?: boolean
}

/** Asks before typed text is lost. Escape means "Keep writing" here. */
export function KeepTyped({ keep, close, leaves }: KeepTypedProps) {
  const action = leaves ? 'Leave' : 'Close'
  return (
    <Window title={`${action} without saving?`} close={keep}>
      <p className="text-muted">What you typed will be lost.</p>
      <div className="flex flex-wrap justify-end gap-2">
        <Button look="plain" onClick={keep}>
          Keep writing
        </Button>
        <Button look="danger" onClick={close}>
          {action}
        </Button>
      </div>
    </Window>
  )
}

/** Numbered steps inside a window or a page. */
export function Steps({ steps }: { steps: { title: string; children: ReactNode }[] }) {
  return (
    <ol className="flex flex-col gap-6">
      {steps.map((step, at) => (
        <li key={step.title} className="flex gap-3">
          <span
            aria-hidden="true"
            className="grid size-6 shrink-0 place-items-center rounded-full border border-line-strong tabular-nums"
          >
            {at + 1}
          </span>
          <div className="flex min-w-0 flex-1 flex-col gap-2">
            <p className="font-medium">{step.title}</p>
            {step.children}
          </div>
        </li>
      ))}
    </ol>
  )
}

type SidePanelProps = {
  title: string
  /** Before the title. See `Tile`. */
  icon?: ReactNode
  /** Beside the title, such as a status. */
  status?: ReactNode
  /** Buttons before the one that closes it. */
  actions?: ReactNode
  close: () => void
  children: ReactNode
}

/**
 * A panel over the right side of a page, which stays usable beside it. Give it a `key` for what it
 * shows. On a phone it covers the page. Like a window, it asks before typed text is lost.
 */
export function SidePanel({ title, icon, status, actions, close, children }: SidePanelProps) {
  const id = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    const before = document.activeElement
    heading.current?.focus()
    return () => {
      if (before instanceof HTMLElement) before.focus()
    }
  }, [])
  const panel = useRef<HTMLElement>(null)
  const typed = useTyped(panel)
  const [asks, setAsks] = useState(false)
  const onKey = useEffectEvent((event: KeyboardEvent) => {
    // A window that is open over the panel closes first, and says so.
    if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing) return
    if (document.querySelector('dialog[open]')) return
    if (!typed()) return close()
    event.preventDefault()
    setAsks(true)
  })
  useEffect(() => {
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [])
  return (
    <section
      ref={panel}
      aria-labelledby={id}
      className="fixed inset-y-0 right-0 z-20 flex w-full flex-col border-line-strong bg-panel shadow-over md:top-14 md:right-0 md:w-[min(44rem,62vw)] md:rounded-tl-lg md:border-t md:border-l motion-safe:animate-panel"
    >
      <div className="flex items-start justify-between gap-4 px-8 pt-8 pb-5 max-md:px-5">
        <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-2">
          {icon}
          <h2
            ref={heading}
            id={id}
            tabIndex={-1}
            className="text-2xl font-semibold tracking-tight wrap-anywhere outline-none"
          >
            {title}
          </h2>
          {status}
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {actions}
          <button
            type="button"
            aria-label="Close"
            className="cursor-pointer rounded-sm p-2 text-muted hover:text-text"
            onClick={() => (typed() ? setAsks(true) : close())}
          >
            <X size={18} />
          </button>
        </div>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto px-8 pb-8 max-md:px-5">
        {children}
      </div>
      {asks && <KeepTyped keep={() => setAsks(false)} close={close} />}
    </section>
  )
}
