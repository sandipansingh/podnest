import { SquareTerminal } from 'lucide-react'
import type { ReactNode } from 'react'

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
