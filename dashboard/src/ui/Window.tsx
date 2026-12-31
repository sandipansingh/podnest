import { X } from 'lucide-react'
import { type ReactNode, useEffect, useId, useRef } from 'react'

type WindowProps = {
  title: string
  close: () => void
  /** `wide` has room for steps, tabs or a DNS record. */
  wide?: boolean
  children: ReactNode
}

/** A window over the page. Show it only while it is open. */
export function Window({ title, close, wide, children }: WindowProps) {
  const dialog = useRef<HTMLDialogElement>(null)
  const id = useId()
  useEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])
  return (
    <dialog
      ref={dialog}
      aria-labelledby={id}
      onCancel={(event) => {
        // The parent takes it away, so that both never disagree.
        event.preventDefault()
        close()
      }}
      className={`m-auto w-[calc(100%-2rem)] rounded-lg border border-line-strong bg-panel p-6 whitespace-normal text-text shadow-over backdrop:bg-page/70 backdrop:backdrop-blur-[2px] ${wide ? 'max-w-2xl' : 'max-w-md'}`}
    >
      <div className="flex flex-col gap-4">
        <h2 id={id} className="text-lg font-medium wrap-anywhere">
          {title}
        </h2>
        {children}
      </div>
    </dialog>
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
 * shows. On a phone it covers the page.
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
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // A window that is open over the panel closes first.
      if (event.key === 'Escape' && !document.querySelector('dialog[open]')) close()
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [close])
  return (
    <section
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
            onClick={close}
          >
            <X size={18} />
          </button>
        </div>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto px-8 pb-8 max-md:px-5">
        {children}
      </div>
    </section>
  )
}
