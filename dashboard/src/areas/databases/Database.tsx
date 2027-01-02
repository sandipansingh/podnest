import { Link, useParams } from '@tanstack/react-router'
import { Play, RotateCw, Square } from 'lucide-react'
import { Suspense, useState } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import { Button, Empty, Load, Problem, Screen } from '../../ui'
import { Facts } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { useNow } from '../../ui/now'
import { Tabs } from '../../ui/Tabs'
import { AppTile } from '../notes/AppTile'
import { Note } from '../notes/Note'
import { Trail } from '../../ui/Trail'
import { ago } from '../deploys/words'
import { useRunsOn } from '../projects/runs-on'
import {
  type Database as Saved,
  nameOf,
  type Place,
  targetOf,
  useChanged,
  useConnection,
  useDatabase,
  usePlaces,
} from './data'
import { isStopped, limitsOf } from './form'
import { StateLabel, Waits } from './parts'
import { tabsOf } from './tabs'
import { kindOf, memoryText, processorText } from './words'
import { MoveData } from './MoveData'

export default function Database() {
  const { serviceId = '' } = useParams({ strict: false })
  const service = useDatabase(serviceId)
  const places = usePlaces()
  if (codeOf(service.error) === 'not_found') {
    return (
      <Screen title="Database not found">
        <Empty>
          It does not exist, was deleted, or you may not see it.{' '}
          <Link to="/databases" className="underline">
            Go to your databases
          </Link>
          .
        </Empty>
      </Screen>
    )
  }
  return (
    <Load query={service}>
      {(database) =>
        database.kind === 'database' ? (
          <Load query={places}>
            {(all) => {
              const place = all.find((one) => one.environment.id === database.environment_id)
              // Another ID is another database: nothing filled in may stay.
              return <Page key={database.id} database={database} place={place} />
            }}
          </Load>
        ) : (
          <Screen title={database.name}>
            <Empty>This is not a database.</Empty>
          </Screen>
        )
      }
    </Load>
  )
}

function Page({ database, place }: { database: Saved; place: Place | undefined }) {
  const { tab: path } = useParams({ strict: false })
  const can = useCan()
  const [waits, setWaits] = useState(false)
  const { problem, misplaced, engine } = database.database
  const base = `/databases/${database.id}`
  const tabs = tabsOf(database)
  const [first, ...others] = tabs
  const tab = path === undefined ? first : others.find((one) => one.path === path)
  return (
    <div>
      <Trail steps={[{ to: '/databases', title: 'Databases' }]} />
      <Screen
        title={database.name}
        icon={<AppTile id={database.id} size="large" of={[engine, 'database']} />}
        status={<StateLabel of={database} />}
        about={
          <>
            {kindOf(database)}
            {place && (
              <>
                {' in '}
                <Link
                  to="/projects/$projectId"
                  params={{ projectId: place.project.id }}
                  className="transition-colors hover:text-text"
                >
                  {nameOf(place)}
                </Link>
              </>
            )}
          </>
        }
        actions={
          place &&
          can('databases.update', targetOf(place)) && (
            <Actions database={database} waits={() => setWaits(true)} />
          )
        }
      >
        {problem && (
          <p role="alert" className="rounded-md bg-failed-bg px-4 py-3 text-failed wrap-anywhere">
            {problem}
          </p>
        )}
        {misplaced && <MoveData version={misplaced.version} />}
        {waits && <Waits />}
        <Note app={database} team_id={place?.project.team_id} />
        <DatabaseFacts database={database} />
        <Tabs
          label="Parts"
          tabs={tabs.map((one) => ({
            to: one === first ? base : `${base}/${one.path}`,
            title: one.title,
          }))}
        />
        <Suspense fallback={<p className="text-muted">Loading…</p>}>
          {tab ? (
            <tab.Component database={database} place={place} />
          ) : (
            <Empty>There is nothing at this address.</Empty>
          )}
        </Suspense>
      </Screen>
    </div>
  )
}

function DatabaseFacts({ database }: { database: Saved }) {
  const { is_file: file, engine_name } = database.database
  const connection = useConnection(database.id, !file).data
  const server = useRunsOn(database.server_id)
  const now = useNow()
  const { memory_mb, cpu_milli } = limitsOf(database.settings)
  const { created_at } = database
  return (
    <Facts
      facts={[
        ...(file
          ? [{ title: 'Kind', value: `${engine_name}, a file` }]
          : [
              { title: 'Memory limit', value: memoryText(memory_mb) },
              { title: 'Processor limit', value: processorText(cpu_milli) },
              {
                title: 'From the internet',
                value: connection
                  ? connection.public_port
                    ? `Open on port ${connection.public_port}`
                    : 'Closed'
                  : '–',
              },
            ]),
        ...(server
          ? [
              {
                title: 'Server',
                value: (
                  <Link to={`/servers/${server.id}`} className="hover:underline">
                    {server.name}
                  </Link>
                ),
              },
            ]
          : []),
        {
          title: 'Created',
          value: (
            <time
              dateTime={new Date(created_at).toISOString()}
              title={new Date(created_at).toLocaleString()}
            >
              {ago(created_at, now)}
            </time>
          ),
        },
      ]}
    />
  )
}

type Question = 'stop' | 'restart'

/** Start, or stop and restart. They stand in the bar on top. */
function Actions({ database, waits }: { database: Saved; waits: () => void }) {
  const { id, name, settings } = database
  const file = database.database.is_file
  const [ask, setAsk] = useState<Question>()
  const changed = useChanged()
  const close = () => setAsk(undefined)
  const params = { params: { path: { id } } }
  const after = (words: string) => async (answer: object) => {
    if (!('id' in answer)) waits()
    await changed(`${name} ${words}.`, answer)
    close()
  }
  const start = api.useMutation('post', '/services/{id}/start', { onSuccess: after('is starting') })
  const stop = api.useMutation('post', '/services/{id}/stop', { onSuccess: after('was stopped') })
  const restart = api.useMutation('post', '/services/{id}/restart', {
    onSuccess: after('is restarting'),
  })
  // What a person chose. The state can also be a failure to do so.
  if (isStopped(settings)) {
    return (
      <>
        <Problem error={start.error} />
        <Button look="go" disabled={start.isPending} onClick={() => start.mutate(params)}>
          <Play size={16} />
          Start
        </Button>
      </>
    )
  }
  return (
    <>
      <Button look="warn-soft" onClick={() => setAsk('restart')}>
        <RotateCw size={16} />
        Restart
      </Button>
      {!file && (
        <Button look="warn-soft" onClick={() => setAsk('stop')}>
          <Square size={16} />
          Stop
        </Button>
      )}
      {ask === 'restart' && (
        <Confirm
          look="warn"
          title={`Restart ${name}?`}
          action="Restart"
          pending={restart.isPending}
          error={restart.error}
          onConfirm={() => restart.mutate(params)}
          close={close}
        >
          {file
            ? 'Apps keep the file. Only backups have to wait for a moment.'
            : 'Apps lose the database for a moment.'}
        </Confirm>
      )}
      {ask === 'stop' && (
        <Confirm
          look="warn"
          title={`Stop ${name}?`}
          action="Stop"
          pending={stop.isPending}
          error={stop.error}
          onConfirm={() => stop.mutate(params)}
          close={close}
        >
          Apps cannot use it until you start it again. Its data stays.
        </Confirm>
      )}
    </>
  )
}
