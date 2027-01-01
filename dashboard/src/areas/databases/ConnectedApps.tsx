import { Link } from '@tanstack/react-router'
import { Plug } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { ConnectedApp } from '../../api/schema'
import { Button, Load } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { type Column, Table } from '../../ui/Table'
import { AppTile } from '../notes/AppTile'
import { ConnectWindow } from './ConnectWindow'
import { type Database, type Place, targetOf, useChanged, useConnection } from './data'
import { Waits } from './parts'

/** The apps that get the address of a database by themselves. */
export function ConnectedApps({ database, place }: { database: Database; place: Place }) {
  const can = useCan()
  const connection = useConnection(database.id)
  const [connects, setConnects] = useState(false)
  const [leaves, setLeaves] = useState<ConnectedApp>()
  const [waits, setWaits] = useState(false)
  const may = (permission: string) => can(permission, targetOf(place))
  if (!may('env_vars.read')) return null
  return (
    <Section
      title="Connected apps"
      about="They get the address and the password with each deploy, without anybody copying them."
      actions={
        may('databases.update') &&
        may('env_vars.create') && (
          <Button look="plain" onClick={() => setConnects(true)}>
            <Plug size={16} />
            Connect an app
          </Button>
        )
      }
    >
      {waits && <Waits />}
      <Load query={connection}>
        {({ apps }) => (
          <>
            <Table
              label="Connected apps"
              rows={apps}
              id={(app) => app.service_id}
              columns={columnsOf(place)}
              actions={
                may('env_vars.delete')
                  ? (app) => (
                      <Button
                        look="danger-soft"
                        aria-label={`Disconnect ${app.app}`}
                        onClick={() => setLeaves(app)}
                      >
                        Disconnect
                      </Button>
                    )
                  : undefined
              }
              empty="No app is connected yet."
            />
            {connects && (
              <ConnectWindow
                from={database}
                taken={apps.map(({ service_id }) => service_id)}
                done={setWaits}
                close={() => setConnects(false)}
              />
            )}
          </>
        )}
      </Load>
      {leaves && (
        <Disconnect
          database={database}
          app={leaves}
          done={setWaits}
          close={() => setLeaves(undefined)}
        />
      )}
    </Section>
  )
}

const columnsOf = (place: Place): Column<ConnectedApp>[] => [
  {
    title: 'App',
    cell: ({ service_id, app, env_vars }) => (
      <>
        <Link
          to="/projects/$projectId/apps/$serviceId"
          params={{ projectId: place.project.id, serviceId: service_id }}
          className="flex items-center gap-3 wrap-anywhere hover:underline"
        >
          <AppTile id={service_id} of={['app']} size="small" />
          {app}
        </Link>
        <span className="mt-1 block font-mono text-[13px] font-normal wrap-anywhere text-muted md:hidden">
          {env_vars.join(', ')}
        </span>
      </>
    ),
  },
  {
    title: 'Env vars',
    wideOnly: true,
    cell: ({ env_vars }) => (
      <span className="font-mono text-[13px] wrap-anywhere">{env_vars.join(', ')}</span>
    ),
  },
]

type Props = {
  database: Database
  app: ConnectedApp
  done: (waits: boolean) => void
  close: () => void
}

function Disconnect({ database, app, done, close }: Props) {
  const changed = useChanged()
  const remove = api.useMutation('delete', '/databases/{id}/apps/{item}', {
    onSuccess: async (answer) => {
      done(!('id' in answer))
      await changed(`${app.app} was disconnected from ${database.name}.`, answer)
      close()
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Disconnect ${app.app} from ${database.name}?`}
      action="Disconnect"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() =>
        remove.mutate({ params: { path: { id: database.id, item: app.service_id } } })
      }
      close={close}
    >
      <p>
        It loses {app.env_vars.join(', ')} with its next deploy. Until then it still gets in. To
        lock it out now, change the password afterwards.
      </p>
    </Confirm>
  )
}
