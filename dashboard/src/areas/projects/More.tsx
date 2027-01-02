import { ChevronDown } from 'lucide-react'
import { type ReactNode, useEffect, useId, useRef, useState } from 'react'
import { Button } from '../../ui'

/** Links that need no button of their own. Give it links or buttons with the look `moreLook`. */
export function More({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false)
  const around = useRef<HTMLDivElement>(null)
  const button = useRef<HTMLButtonElement>(null)
  const id = useId()
  useEffect(() => {
    if (!open) return
    const onOutside = (event: Event) => {
      if (!around.current?.contains(event.target as Node)) setOpen(false)
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      setOpen(false)
      button.current?.focus()
    }
    document.addEventListener('pointerdown', onOutside)
    document.addEventListener('focusin', onOutside)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('pointerdown', onOutside)
      document.removeEventListener('focusin', onOutside)
      document.removeEventListener('keydown', onKey)
    }
  }, [open])
  return (
    <div ref={around} className="relative">
      <Button
        ref={button}
        look="plain"
        aria-expanded={open}
        aria-controls={id}
        onClick={() => setOpen(!open)}
      >
        More
        <ChevronDown size={16} />
      </Button>
      <div
        id={id}
        role="presentation"
        hidden={!open}
        // A window that an entry opens gives the keyboard back to the button.
        onClick={(event) => {
          if (!event.currentTarget.contains(event.target as Node)) return
          button.current?.focus()
          setOpen(false)
        }}
        className="absolute top-full right-0 z-30 mt-2 flex w-56 flex-col rounded-md border border-line-strong bg-raised p-1 shadow-over [&[hidden]]:hidden"
      >
        {children}
      </div>
    </div>
  )
}

export const moreLook = 'rounded-sm px-3 py-2 font-medium hover:bg-selected'
