import { SquareTerminal } from 'lucide-react'
import type { ReactNode } from 'react'
import { Problem } from '../../ui'

/** The box of a terminal. It has the same size before and after it opens, so nothing jumps. */
export function Frame(props: { title: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <section
      aria-label="Terminal"
      className="w-full overflow-hidden rounded-lg border border-line bg-panel"
    >
      <div className="flex min-h-12 items-center gap-3 border-b border-line bg-raised px-4 py-1.5">
        <SquareTerminal size={16} className="shrink-0 text-muted" />
        <p className="min-w-0 flex-1 truncate font-mono text-muted" title={props.title}>
          {props.title}
        </p>
        {props.actions}
      </div>
      <div className="h-[60vh] min-h-80">{props.children}</div>
    </section>
  )
}

/** What stands in the box while no terminal is open. */
export function Middle(props: { title: string; error?: unknown; children: ReactNode }) {
  return (
    <div className="flex h-full flex-col items-center justify-center overflow-y-auto bg-dots p-5">
      <div className="flex w-full max-w-md flex-col items-center gap-4 rounded-lg border border-line bg-raised p-6 text-center shadow-card">
        <h2 className="text-base font-semibold">{props.title}</h2>
        {props.children}
        <Problem error={props.error} />
      </div>
    </div>
  )
}
