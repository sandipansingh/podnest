import { useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, Empty, Field, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { AskBeforeLeaving } from '../../ui/unsaved'
import { NoteAndIcon } from '../notes/NoteAndIcon'
import { MoveServer } from '../servers/MoveServer'
import { type Database, type Place, targetOf, useChanged, useConnection, useEngines } from './data'
import { removeFirst } from './extras'
import { changesAddress, editFrom, limitsOf } from './form'
import { LimitFields, limitNames } from './LimitFields'
import { Line, Waits } from './parts'
import { Version } from './Version'

export function Settings({ database, place }: { database: Database; place: Place | undefined }) {
  const can = useCan()
  const may = (permission: string) => place !== undefined && can(permission, targetOf(place))
  const [mayUpdate, mayDelete] = [may('databases.update'), may('databases.delete')]
  if (!mayUpdate && !mayDelete) return <Empty>Your role cannot change this database.</Empty>
  return (
    <AskBeforeLeaving>
      {mayUpdate && <Change database={database} />}
      {mayUpdate && (
        <NoteAndIcon
          app={database}
          team_id={place && targetOf(place).team_id}
          tile={{ of: [database.database.engine, 'database'] }}
        />
      )}
      {mayUpdate && place && !database.database.is_file && (
        <Version database={database} place={place} />
      )}
      {place && <MoveServer service={database} team_id={targetOf(place).team_id} />}
      {mayDelete && !database.database.is_file && <Clear database={database} />}
      {mayDelete && <Delete database={database} />}
    </AskBeforeLeaving>
  )
}

function Change({ database }: { database: Database }) {
  const { id, name } = database
  const [edit, setEdit] = useState<ReturnType<typeof editFrom>>()
  const edited = edit?.settings as { image?: string | null } | undefined
  const remove =
    edited?.image !== undefined
      ? removeFirst(limitsOf(database.settings).image, edited.image ?? undefined)
      : undefined
  const file = database.database.is_file
  const [same, setSame] = useState(false)
  const engine = useEngines().data?.find((one) => one.id === database.database.engine)
  const changed = useChanged()
  const save = api.useMutation('patch', '/services/{id}', {
    onSuccess: async (answer) => {
      await changed(`${name} was changed.`, answer)
      setEdit(undefined)
    },
  })
  const send = (body: NonNullable<typeof edit>) => save.mutate({ params: { path: { id } }, body })
  return (
    <Section
      title={file ? 'General' : 'Name and limits'}
      about={file ? undefined : 'New limits restart the database. A new name does not.'}
    >
      <Panel>
        <form
          // After a save or an undo, the fields show what is saved now.
          // It also waits for the kinds, because they say which fields there are.
          key={JSON.stringify([name, database.settings, engine?.id])}
          className="flex flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            save.reset()
            const wanted = editFrom(new FormData(event.currentTarget), database)
            setSame(!wanted)
            // Only the limits need a restart.
            if (wanted?.settings) setEdit(wanted)
            else if (wanted) send(wanted)
          }}
        >
          <div className="grid items-start gap-x-8 gap-y-5 lg:grid-cols-2">
            <Field
              label="Name"
              name="name"
              required
              defaultValue={name}
              hint="The address for apps stays the same."
              error={save.error}
            />
            {!file && (
              <LimitFields
                now={limitsOf(database.settings)}
                engine={engine}
                version={database.database.version}
                error={save.error}
              />
            )}
          </div>
          {!edit && (
            <Problem error={save.error} fields={file ? ['name'] : ['name', ...limitNames]} />
          )}
          <div className="flex items-center gap-4">
            <Button look="plain" type="submit" disabled={save.isPending}>
              Save
            </Button>
            {same && <output className="text-muted">Nothing is different.</output>}
          </div>
        </form>
      </Panel>
      {save.data && !('id' in save.data) && <Waits />}
      {edit && (
        <Confirm
          look="warn"
          title={`Change the settings of ${name}?`}
          action="Save and restart"
          pending={save.isPending}
          error={save.error}
          onConfirm={() => send(edit)}
          close={() => setEdit(undefined)}
        >
          The database restarts, so apps lose it for a moment.
          {edit.settings &&
            'options' in edit.settings &&
            ' If it does not know a setting or its value, it does not start until you change that back.'}
          {changesAddress(database.settings, edit) &&
            ' Its address changes too. Apps that still run with the old one cannot connect, so deploy each app that uses it again right after.'}
          {remove && (
            <>
              {' '}
              The new image takes an extra away. First run <code>{remove}</code> in the database, or
              its backups fail. If PostgreSQL refuses, a table still uses it.
            </>
          )}
        </Confirm>
      )}
    </Section>
  )
}

function Clear({ database: { id, name } }: { database: Database }) {
  const [asks, setAsks] = useState(false)
  const apps = useConnection(id, asks).data?.apps ?? []
  const changed = useChanged()
  const empty = api.useMutation('post', '/databases/{id}/empty', {
    onSuccess: async (answer) => {
      setAsks(false)
      await changed(`${name} was emptied.`, answer)
    },
  })
  return (
    <Section title="Empty this database">
      <Line
        action={
          <Button look="danger" onClick={() => setAsks(true)}>
            Empty
          </Button>
        }
      >
        <p>It starts again without any data. Its address, password and settings stay.</p>
        <p className="text-muted">You can bring the data back for 7 days.</p>
      </Line>
      {empty.data && !('id' in empty.data) && <Waits />}
      {asks && (
        <Confirm
          look="danger"
          title={`Empty ${name}?`}
          action="Empty"
          pending={empty.isPending}
          error={empty.error}
          onConfirm={() => empty.mutate({ params: { path: { id } } })}
          close={() => setAsks(false)}
        >
          Everything in it goes, also users and extensions that somebody added.{' '}
          {apps.length > 0
            ? `These apps lose their data: ${apps.map(({ app }) => app).join(', ')}. Restart them afterwards, because many make their tables only when they start. `
            : 'Restart the apps that use it afterwards, because many make their tables only when they start. '}
          For 7 days you can go back to the data of now, under Version.
        </Confirm>
      )}
    </Section>
  )
}

function Delete({ database: { id, name, database } }: { database: Database }) {
  const [asks, setAsks] = useState(false)
  const apps = useConnection(id, asks).data?.apps ?? []
  const navigate = useNavigate()
  const changed = useChanged()
  const remove = api.useMutation('delete', '/services/{id}', {
    onSuccess: async (answer) => {
      setAsks(false)
      // With a plan it is still there until someone approves.
      if ('id' in answer) await navigate({ to: '/databases', ignoreBlocker: true })
      await changed(`${name} was deleted.`, answer)
    },
  })
  return (
    <Section title="Delete this database">
      <Line
        action={
          <Button look="danger" onClick={() => setAsks(true)}>
            Delete
          </Button>
        }
      >
        <p>
          {database.is_file
            ? 'Take the file away from all apps first.'
            : 'Apps that use it stop working.'}
        </p>
        <p className="text-muted">You can bring it back with its data for 7 days.</p>
      </Line>
      {remove.data && !('id' in remove.data) && <Waits />}
      {asks && (
        <Confirm
          look="danger"
          title={`Delete ${name}?`}
          action="Delete"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id } } })}
          close={() => setAsks(false)}
        >
          {apps.length > 0
            ? `It stops, and these apps lose their data: ${apps.map(({ app }) => app).join(', ')}. `
            : !database.is_file && 'It stops, and apps that use it stop working. '}
          Its data stays in the bin for 7 days, and you can restore it until then.
        </Confirm>
      )}
    </Section>
  )
}
