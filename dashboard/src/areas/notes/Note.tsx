import { ChevronDown, Pencil, StickyNote } from 'lucide-react'
import { useId, useState } from 'react'
import { useCan } from '../../api/access'

import { ApiError, api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { box, focus } from '../../ui/fields'
import { Window } from '../../ui/Window'
import { useRefresh } from '../projects/data'
import { isLong, left } from './words'

type Props = { app: Service; team_id: string | undefined }

export const useNote = (id: string) =>
  api.useQuery('get', '/services/{id}/note', { params: { path: { id } } })

/** Who may change the note and the icon. */
export const useMayWrite = ({ app, team_id }: Props) => {
  const can = useCan()
  const { project_id, environment_id } = app
  return team_id !== undefined && can('services.update', { team_id, project_id, environment_id })
}

/** What somebody wrote down about an app, on top of its page. Nothing if there is no note. */
export function Note(props: Props) {
  const text = useNote(props.app.id).data?.text
  const mayWrite = useMayWrite(props)
  const [whole, setWhole] = useState(false)
  const [open, setOpen] = useState(false)
  if (!text) return null
  return (
    <section
      aria-label="Note"
      className="flex items-start gap-3 rounded-lg border border-line bg-raised px-5 py-4 shadow-card max-md:px-4"
    >
      <StickyNote size={16} aria-hidden="true" className="mt-0.5 shrink-0 text-muted" />
      <div className="flex min-w-0 flex-1 flex-col items-start gap-2">
        {/* Plain text. It must never become HTML. */}
        <p
          className={`w-full whitespace-pre-wrap wrap-anywhere ${isLong(text) && !whole ? 'line-clamp-3' : ''}`}
        >
          {text}
        </p>
        {isLong(text) && (
          <button
            type="button"
            aria-expanded={whole}
            onClick={() => setWhole(!whole)}
            className="flex cursor-pointer items-center gap-1 text-muted transition-colors hover:text-text"
          >
            {whole ? 'Show less' : 'Show all'}
            <ChevronDown
              size={16}
              aria-hidden="true"
              className={`motion-safe:transition-transform ${whole ? 'rotate-180' : ''}`}
            />
          </button>
        )}
      </div>
      {mayWrite && (
        <button
          type="button"
          aria-label="Edit note"
          title="Edit note"
          onClick={() => setOpen(true)}
          className="-my-1.5 -mr-2 grid size-8 shrink-0 cursor-pointer place-items-center rounded-md text-muted transition-colors hover:bg-selected hover:text-text"
        >
          <Pencil size={16} />
        </button>
      )}
      {open && (
        <Window title={`Note on ${props.app.name}`} close={() => setOpen(false)}>
          <NoteForm app={props.app} saved={text} done={() => setOpen(false)} first />
        </Window>
      )}
    </section>
  )
}

type FormProps = {
  app: Service
  saved: string
  mayWrite?: boolean
  done?: () => void
  /** The first field of a window. */
  first?: boolean
}

export function NoteForm({ app, saved, mayWrite = true, done, first }: FormProps) {
  const id = useId()
  const refresh = useRefresh()
  const [text, setText] = useState(saved)
  const save = api.useMutation('put', '/services/{id}/note', {
    onSuccess: async (answer) => {
      offerUndo(text.trim() ? 'The note was saved.' : 'The note was taken away.', answer)
      done?.()
      await refresh()
    },
  })
  const room = left(text)
  const error: unknown = save.error
  const problem = error instanceof ApiError && error.field === 'text' ? error.message : undefined
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({ params: { path: { id: app.id } }, body: { text: text.trim() || null } })
      }}
    >
      <fieldset disabled={!mayWrite} className="flex min-w-0 flex-col gap-4">
        <div className="flex flex-col gap-2">
          <label htmlFor={id} className="font-medium">
            Note
          </label>
          <textarea
            id={id}
            ref={first ? focus : undefined}
            rows={6}
            value={text}
            placeholder="Ask Dana before you restart this."
            aria-invalid={room < 0 || problem !== undefined}
            aria-describedby={`${id}-hint ${id}-room`}
            onChange={(event) => setText(event.target.value)}
            className={`py-2 ${box}`}
          />
          <div className="flex items-start justify-between gap-4 text-muted">
            <p id={`${id}-hint`} className={problem ? 'text-failed' : undefined}>
              {problem ?? 'Everybody who sees this app can read it, so write no passwords here.'}
            </p>
            <p
              id={`${id}-room`}
              className={`shrink-0 tabular-nums ${room < 0 ? 'text-failed' : ''}`}
            >
              {room < 0 ? `${-room} too many` : `${room} left`}
            </p>
          </div>
        </div>
        <Problem error={error} fields={['text']} />
        {mayWrite && (
          <Button
            type="submit"
            look={done ? 'main' : 'plain'}
            className="self-start"
            disabled={save.isPending || room < 0 || text.trim() === saved}
          >
            Save note
          </Button>
        )}
      </fieldset>
    </form>
  )
}
