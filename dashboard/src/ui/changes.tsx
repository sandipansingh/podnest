import { useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useEffect, useId, useRef } from 'react'
import { api } from '../api/client'
import { Button, Problem } from '.'
import { closeUndo, type Undoable, useUndo } from './undo'

export { offerUndo } from './undo'

type ConfirmProps = {
  /** A question that names the exact item, such as `Delete My Shop?` */
  title: string
  /** The button that does it, such as `Delete project` */
  action: string
  /** What will happen. */
  children?: ReactNode
  pending?: boolean
  error?: unknown
  onConfirm: () => void
  close: () => void
}

/** Asks before something risky. Show it only while the question is open. */
export function Confirm(props: ConfirmProps) {
  const dialog = useRef<HTMLDialogElement>(null)
  const title = useId()
  useEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])
  return (
    <dialog
      ref={dialog}
      aria-labelledby={title}
      onCancel={(event) => {
        // The parent takes it away, so that both never disagree.
        event.preventDefault()
        props.close()
      }}
      className="m-auto w-full max-w-md rounded-md border border-line bg-panel p-6 text-text backdrop:bg-page/70"
    >
      <div className="flex flex-col gap-4">
        <h2 id={title} className="text-lg font-medium break-words">
          {props.title}
        </h2>
        {props.children}
        <Problem error={props.error} />
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" onClick={props.close}>
            Cancel
          </Button>
          <Button disabled={props.pending} onClick={props.onConfirm}>
            {props.action}
          </Button>
        </div>
      </div>
    </dialog>
  )
}

/** Shows the newest offer to take a change back. `Frame` draws it once, for every screen. */
export function UndoNotice() {
  const offered = useUndo()
  return (
    <output className="fixed inset-x-4 bottom-4 z-10 mx-auto max-w-md">
      {offered && <Offer key={offered.eventId} {...offered} />}
    </output>
  )
}

function Offer({ text, eventId }: Undoable) {
  const queries = useQueryClient()
  const undo = api.useMutation('post', '/audit-events/{id}/undo', {
    onSuccess: async () => {
      closeUndo()
      // Undo can change anything, so everything is read again.
      await queries.invalidateQueries()
    },
  })
  return (
    <div className="flex flex-col gap-3 rounded-md border border-line-strong bg-panel p-3">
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
