import { Link } from '@tanstack/react-router'
import { ChevronRight } from 'lucide-react'
import { createContext, type ReactNode, useContext } from 'react'
import { createPortal } from 'react-dom'

/** The bar on top of every page, where `Frame` leaves a place for the way back and the title. */
export const Bar = createContext<{
  trail: HTMLElement | null
  title: HTMLElement | null
  actions: HTMLElement | null
}>({ trail: null, title: null, actions: null })

type Step = { to: string; title: string; search?: Record<string, string> }

/** The way back up. It shows in the bar on top, wherever the page draws it. Phones only have room for the page before. */
export function Trail({ steps }: { steps: Step[] }) {
  const { trail } = useContext(Bar)
  if (!trail) return null
  return createPortal(
    <nav aria-label="Breadcrumb" className="min-w-0">
      <ol className="flex min-w-0 items-center text-muted">
        {steps.map((step) => (
          <li key={step.to} className="flex min-w-0 items-center max-md:not-last:hidden">
            <Link to={step.to} search={step.search ?? {}} className="truncate hover:text-text">
              {step.title}
            </Link>
            <ChevronRight size={14} className="mx-2 shrink-0" />
          </li>
        ))}
      </ol>
    </nav>,
    trail,
  )
}

/** The end of the way back. The page has the title too, so only eyes need this one. */
export function BarTitle({ children }: { children: string }) {
  const { title } = useContext(Bar)
  return title && createPortal(<span aria-hidden="true">{children}</span>, title)
}

/** The buttons of the page stand at the end of the bar, so they stay while the page scrolls. */
export function BarActions({ children }: { children: ReactNode }) {
  const { actions } = useContext(Bar)
  return actions && createPortal(children, actions)
}
