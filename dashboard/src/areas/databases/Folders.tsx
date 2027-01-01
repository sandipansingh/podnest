import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { DatabaseConnection } from '../../api/schema'
import { Button, Field, Load } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { type Column, Table } from '../../ui/Table'
import { type Database, type Place, targetOf, useApps, useChanged, useConnection } from './data'
import { Ask, Line, Waits } from './parts'

type Folder = DatabaseConnection['folders'][number]

/** The apps that have the file of a database such as SQLite. */
export function Folders({ database, place }: { database: Database; place: Place | undefined }) {
  const can = useCan()
  const connection = useConnection(database.id)
  const [gives, setGives] = useState(false)
  const [takes, setTakes] = useState<Folder>()
  const [said, setSaid] = useState<'changed' | 'waits'>()
  const may = (permission: string) => place !== undefined && can(permission, targetOf(place))
  const done = (answer: object) => setSaid('id' in answer ? 'changed' : 'waits')
  return (
    <Section
      title="Apps with this file"
      about={`${database.database.engine_name} is a file, not a server. Give an app its folder, and the app opens the file itself.`}
      actions={
        may('databases.update') &&
        may('volumes.create') && (
          <Button look="plain" onClick={() => setGives(true)}>
            Give it to an app
          </Button>
        )
      }
    >
      {said === 'waits' && <Waits />}
      {said === 'changed' && (
        <Line>
          <output>The app gets the change with its next deploy or restart.</output>
        </Line>
      )}
      <Load query={connection}>
        {({ folders }) => (
          <>
            <Table
              label="Apps with this file"
              rows={folders}
              id={(folder) => folder.volume_id}
              columns={columnsOf(place)}
              actions={may('volumes.delete') ? takeAway(setTakes) : undefined}
              empty="No app has this file yet."
            />
            {gives && (
              <Give
                database={database}
                folders={folders}
                done={done}
                close={() => setGives(false)}
              />
            )}
          </>
        )}
      </Load>
      {takes && (
        <TakeAway
          database={database}
          folder={takes}
          done={done}
          close={() => setTakes(undefined)}
        />
      )}
    </Section>
  )
}

const columnsOf = (place: Place | undefined): Column<Folder>[] => [
  {
    title: 'App',
    cell: ({ service_id, app, file }) => (
      <>
        {place ? (
          <Link
            to="/projects/$projectId/apps/$serviceId"
            params={{ projectId: place.project.id, serviceId: service_id }}
            className="wrap-anywhere hover:underline"
          >
            {app}
          </Link>
        ) : (
          app
        )}
        <span className="block font-mono text-[13px] font-normal wrap-anywhere text-muted md:hidden">
          {file}
        </span>
      </>
    ),
  },
  {
    title: 'The file in this app',
    wideOnly: true,
    cell: ({ file }) => <span className="font-mono text-[13px]">{file}</span>,
  },
]

const takeAway = (choose: (folder: Folder) => void) => (folder: Folder) => (
  <Button
    look="danger-soft"
    className="whitespace-nowrap"
    aria-label={`Take it away from ${folder.app}`}
    onClick={() => choose(folder)}
  >
    Take away
  </Button>
)

type Props = { database: Database; done: (answer: object) => void; close: () => void }

function Give({ database, folders, done, close }: Props & { folders: Folder[] }) {
  const { id, name } = database
  const changed = useChanged()
  const apps = useApps(database)
  const give = api.useMutation('post', '/databases/{id}/folders', {
    onSuccess: async (answer) => {
      done(answer)
      await changed(`An app got ${name}.`, answer)
      close()
    },
  })
  const free = (apps.data ?? []).filter((app) => folders.every((one) => one.service_id !== app.id))
  return (
    <Ask
      title={`Give ${name} to an app?`}
      action="Give it"
      pending={give.isPending || free.length === 0}
      error={give.error ?? apps.error}
      fields={['service_id', 'mount_path']}
      submit={(form) => {
        const mount_path = String(form.get('mount_path') ?? '').trim()
        give.mutate({
          params: { path: { id } },
          body: {
            service_id: String(form.get('service_id') ?? ''),
            ...(mount_path && { mount_path }),
          },
        })
      }}
      close={close}
    >
      <p>
        The app can read, change and delete everything in this database. While it has the file, it
        cannot move to another server.
      </p>
      <Select
        label="App"
        name="service_id"
        hint={
          apps.data && free.length === 0
            ? 'There is no other app in the same environment and on the same server.'
            : 'Apps in the same environment and on the same server.'
        }
        error={give.error}
      >
        {free.map((app) => (
          <option key={app.id} value={app.id}>
            {app.name}
          </option>
        ))}
      </Select>
      <Field
        label="Folder in the app"
        name="mount_path"
        placeholder="/data"
        hint="Empty means /data. Use a folder that the app does not have yet."
        error={give.error}
      />
    </Ask>
  )
}

function TakeAway({ database, folder, done, close }: Props & { folder: Folder }) {
  const changed = useChanged()
  const remove = api.useMutation('delete', '/services/{id}/volumes/{item}', {
    onSuccess: async (answer) => {
      done(answer)
      await changed(`${database.name} was taken away from ${folder.app}.`, answer)
      close()
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Take ${database.name} away from ${folder.app}?`}
      action="Take away"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() =>
        remove.mutate({ params: { path: { id: folder.service_id, item: folder.volume_id } } })
      }
      close={close}
    >
      After its next deploy or restart, the app does not see the file any more. The data stays in
      the database.
    </Confirm>
  )
}
