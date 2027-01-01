import { useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useEffect, useState } from 'react'
import { api } from '../api/client'
import { Button, Problem, type Strong } from '.'
import { closeUndo, type Undoable, useUndo } from './undo'
import { Window } from './Window'

export { offerUndo } from './undo'

type ConfirmProps = {
  /** A question that names the exact item, such as `Delete My Shop?` */
  title: string
  /** The button that does it, such as `Delete project` */
  action: string
  /** What that button does: `danger` for a delete, `warn` for a stop. See `Button`. */
  look?: Strong
  /** What will happen. */
  children?: ReactNode
  pending?: boolean
  error?: unknown
  onConfirm: () => void
  close: () => void
}

/** Asks before something risky. Show it only while the question is open. */
export function Confirm(props: ConfirmProps) {
  return (
    <Window title={props.title} close={props.close}>
      {props.children}
      <Problem error={props.error} />
      <div className="flex flex-wrap justify-end gap-2">
        <Button look="plain" onClick={props.close}>
          Cancel
        </Button>
        <Button look={props.look} disabled={props.pending} onClick={props.onConfirm}>
          {props.action}
        </Button>
      </div>
    </Window>
  )
}

/** Shows the newest offer to take a change back. `Frame` draws it once, for every screen. */
export function UndoNotice() {
  const offered = useUndo()
  return (
    <output className="fixed inset-x-4 bottom-4 z-30 mx-auto max-w-md">
      {offered && <Offer key={offered.eventId} {...offered} />}
    </output>
  )
}

/** Long enough to read it and to reach it. Later, the history still has Undo. */
const STAYS = 60_000

function Offer({ text, eventId }: Undoable) {
  const queries = useQueryClient()
  // It waits while someone is on it.
  const [held, setHeld] = useState(false)
  const undo = api.useMutation('post', '/audit-events/{id}/undo', {
    onSuccess: async () => {
      closeUndo()
      // Undo can change anything, so everything is read again.
      await queries.invalidateQueries()
    },
  })
  const stays = held || undo.isPending || undo.isError
  useEffect(() => {
    if (stays) return undefined
    const timer = setTimeout(closeUndo, STAYS)
    return () => clearTimeout(timer)
  }, [stays])
  return (
    <div
      className="flex flex-col gap-3 rounded-md border border-line-strong bg-panel p-3 motion-safe:animate-rise"
      onPointerEnter={() => setHeld(true)}
      onPointerLeave={() => setHeld(false)}
      onFocus={() => setHeld(true)}
      onBlur={() => setHeld(false)}
    >
      <div className="flex items-center justify-between gap-3">
        <p className="min-w-0 break-words">{text}</p>
        <div className="flex shrink-0 gap-2">
          <Button
            look="plain"
            disabled={undo.isPending}
            onClick={() => undo.mutate({ params: { path: { id: eventId } } })}
          >
            Undo
          </Button>
          <Button look="plain" onClick={closeUndo}>
            Close
          </Button>
        </div>
      </div>
      <Problem error={undo.error} />
    </div>
  )
}
