import { Check as CheckIcon, Pencil, Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { api } from '../../api/client'
import type { StatusNote, StatusNoteKind, StatusPage } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow, IconButton, When } from '../teams/parts'

const kinds: Record<StatusNoteKind, string> = {
  problem: 'A problem',
  work: 'Planned work',
  info: 'Something else',
}

function State({ note }: { note: StatusNote }) {
  if (note.kind === 'info') return <Status look="asleep">Info</Status>
  if (note.over_at)
    return <Status look="live">{note.kind === 'problem' ? 'Solved' : 'Done'}</Status>
  return <Status look="building">{note.kind === 'problem' ? 'Problem' : 'Planned work'}</Status>
}

type Open = 'new' | { change: StatusNote } | { remove: StatusNote }

/** What the team tells its visitors. */
export function Notes({ page, mayChange }: { page: StatusPage; mayChange: boolean }) {
  const refresh = useRefresh()
  const [open, setOpen] = useState<Open>()
  const done = (text: string) => async (answer: unknown) => {
    offerUndo(text, answer)
    await refresh()
    setOpen(undefined)
  }
  const write = api.useMutation('post', '/status-pages/{id}/notes', {
    onSuccess: done('The note was written.'),
  })
  const change = api.useMutation('put', '/status-pages/{id}/notes/{note}', {
    onSuccess: done('The note was changed.'),
  })
  const remove = api.useMutation('delete', '/status-pages/{id}/notes/{note}', {
    onSuccess: done('The note was deleted.'),
  })
  const close = () => {
    write.reset()
    change.reset()
    remove.reset()
    setOpen(undefined)
  }
  const at = (note: StatusNote) => ({ params: { path: { id: page.id, note: note.id } } })
  const changing = typeof open === 'object' && 'change' in open ? open.change : undefined
  const removing = typeof open === 'object' && 'remove' in open ? open.remove : undefined
  return (
    <Section
      title="Notes"
      about="Tell visitors what goes on, such as “We are working on it”."
      actions={
        mayChange && (
          <Button look="plain" onClick={() => setOpen('new')}>
            <Plus size={16} />
            Write a note
          </Button>
        )
      }
    >
      {page.notes.length === 0 ? (
        <p className="rounded-lg border border-line bg-panel px-5 py-4 text-muted">
          There are no notes.
        </p>
      ) : (
        <List label="Notes">
          {page.notes.map((note) => (
            <Row
              key={note.id}
              title={
                <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
                  {note.title}
                  <State note={note} />
                </span>
              }
              about={
                <>
                  <When at={note.at} />
                  {note.text && <p className="whitespace-pre-line">{note.text}</p>}
                </>
              }
            >
              {mayChange && (
                <>
                  {note.kind !== 'info' && !note.over_at && (
                    <Button
                      look="go-soft"
                      disabled={change.isPending}
                      onClick={() => {
                        const { kind, title, text } = note
                        change.mutate({ ...at(note), body: { kind, title, text, over: true } })
                      }}
                    >
                      <CheckIcon size={16} />
                      {note.kind === 'problem' ? 'Solved' : 'Done'}
                    </Button>
                  )}
                  <IconButton
                    icon={Pencil}
                    label={`Change ${note.title}`}
                    onClick={() => setOpen({ change: note })}
                  />
                  <IconButton
                    icon={Trash2}
                    look="danger-soft"
                    label={`Delete ${note.title}`}
                    onClick={() => setOpen({ remove: note })}
                  />
                </>
              )}
            </Row>
          ))}
        </List>
      )}
      {!open && <Problem error={change.error} />}
      {(open === 'new' || changing) && (
        <NoteWindow
          note={changing}
          on={page.on}
          pending={write.isPending || change.isPending}
          error={changing ? change.error : write.error}
          send={(note) =>
            changing
              ? change.mutate({ ...at(changing), body: note })
              : write.mutate({ params: { path: { id: page.id } }, body: note })
          }
          close={close}
        />
      )}
      {removing && (
        <Confirm
          look="danger"
          title={`Delete ${removing.title}?`}
          action="Delete note"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate(at(removing))}
          close={close}
        >
          <p>Visitors do not see it any more. To show that a problem is over, mark it as solved.</p>
        </Confirm>
      )}
    </Section>
  )
}

type NoteWindowProps = {
  note?: StatusNote
  /** Whether visitors see it at once. */
  on: boolean
  pending: boolean
  error: unknown
  send: (note: { kind: StatusNoteKind; title: string; text: string; over: boolean }) => void
  close: () => void
}

function NoteWindow({ note, on, send, ...props }: NoteWindowProps) {
  const [kind, setKind] = useState<StatusNoteKind>(note?.kind ?? 'problem')
  return (
    <FormWindow
      {...props}
      wide
      title={note ? 'Change the note' : 'Write a note'}
      action={note ? 'Save note' : on ? 'Publish note' : 'Save note'}
      fields={['title', 'text']}
      send={(form) =>
        send({
          kind,
          title: String(form.get('title')),
          text: String(form.get('text')),
          over: form.has('over'),
        })
      }
    >
      <Select
        label="What is it about?"
        name="kind"
        value={kind}
        onChange={(event) => setKind(event.target.value as StatusNoteKind)}
      >
        {Object.entries(kinds).map(([value, words]) => (
          <option key={value} value={value}>
            {words}
          </option>
        ))}
      </Select>
      <Field
        ref={focus}
        label="Title"
        name="title"
        required
        maxLength={200}
        defaultValue={note?.title}
        placeholder="Paying does not work"
        error={props.error}
      />
      <TextArea
        label="Text"
        name="text"
        rows={4}
        maxLength={2000}
        spellCheck
        autoCapitalize="sentences"
        className="w-full rounded-md border border-line-strong/80 bg-page px-3 py-2"
        defaultValue={note?.text}
        placeholder="We are working on it."
        hint={on ? 'Everyone can read it at once.' : 'Visitors read it when the page is public.'}
        error={props.error}
      />
      {note && kind !== 'info' && (
        <Check label="It is over" name="over" defaultChecked={Boolean(note.over_at)} />
      )}
    </FormWindow>
  )
}
