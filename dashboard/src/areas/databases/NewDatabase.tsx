import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, buttonLook, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Check, Select } from '../../ui/fields'
import { Tile } from '../../ui/Tile'
import { Trail } from '../../ui/Trail'
import { ServerChoice } from '../projects/ServerChoice'
import {
  type Engine,
  nameOf,
  type Place,
  targetOf,
  useChanged,
  useDatabase,
  useEngines,
  usePlaces,
} from './data'
import { newFrom } from './form'
import { LimitFields, limitNames } from './LimitFields'
import { inOrder, versionsText } from './words'
import { hasSecret, Line, OnlyOnce, Waits } from './parts'

export default function NewDatabase() {
  const places = usePlaces()
  const engines = useEngines()
  const can = useCan()
  return (
    <div>
      <Trail steps={[{ to: '/databases', title: 'Databases' }]} />
      <Screen
        title="New database"
        about="Only apps in the same place can reach it, until you open it to the internet."
      >
        <Load query={places}>
          {(all) => {
            const allowed = all.filter((place) => can('databases.create', targetOf(place)))
            if (all.length === 0) {
              return (
                <Empty>
                  A database belongs to a project.{' '}
                  <Link to="/projects" className="underline">
                    Create a project first
                  </Link>
                  .
                </Empty>
              )
            }
            if (allowed.length === 0) return <Empty>Your role cannot create databases.</Empty>
            return (
              <Load query={engines}>
                {(kinds) => <Form places={allowed} engines={inOrder(kinds)} />}
              </Load>
            )
          }}
        </Load>
      </Screen>
    </div>
  )
}

function Form({ places, engines }: { places: Place[]; engines: Engine[] }) {
  const wanted = new URLSearchParams(window.location.search).get('environment')
  const [engineId, setEngineId] = useState(engines[0]?.id)
  const [environmentId, setEnvironmentId] = useState(wanted)
  const [more, setMore] = useState(false)
  const place = places.find((one) => one.environment.id === environmentId) ?? places[0]!
  const engine = engines.find((one) => one.id === engineId)
  const [chosenVersion, setVersion] = useState<string>()
  const version = chosenVersion ?? engine?.versions[0]
  const file = engine?.is_file ?? false
  const changed = useChanged()
  // `gcTime` forgets the password when this page is closed.
  const create = api.useMutation('post', '/services', {
    gcTime: 0,
    onSuccess: (answer, { body }) => changed(`${body.name} was created.`, answer),
    onError: () => setMore(true),
  })
  const made = create.data
  const madeId = made && 'id' in made ? made.id : undefined
  const running = useDatabase(madeId ?? '', madeId !== undefined).data?.database.state === 'running'

  if (made && !('id' in made)) return <Waits />
  if (made) {
    return (
      <Section
        title={
          file
            ? 'Your database is being made'
            : running
              ? 'Your database runs'
              : 'Your database is being started'
        }
        actions={
          <Link
            to="/databases/$serviceId"
            params={{ serviceId: made.id }}
            className={buttonLook('plain')}
          >
            Open the database
          </Link>
        }
      >
        {file ? (
          <Line>
            <p>Next, give it to an app.</p>
            <p className="text-muted">Open the database to choose the app and the folder.</p>
          </Line>
        ) : (
          hasSecret(made) && <OnlyOnce made={made} />
        )}
      </Section>
    )
  }
  return (
    <form
      className="grid grid-cols-1 items-start gap-6 lg:grid-cols-[minmax(0,1fr)_26rem]"
      onSubmit={(event) => {
        event.preventDefault()
        create.mutate({ body: newFrom(new FormData(event.currentTarget)) })
      }}
    >
      <Kinds
        engines={engines}
        chosen={engineId}
        choose={(id) => {
          setEngineId(id)
          setVersion(undefined)
        }}
      />
      <Panel>
        <div className="flex flex-col gap-5">
          <Field
            label="Name"
            name="name"
            required
            placeholder="Shop DB"
            hint="Apps reach it under this name, so its address stays the same later."
            error={create.error}
          />
          <Select
            label="Project"
            name="environment_id"
            value={place.environment.id}
            onChange={(event) => setEnvironmentId(event.target.value)}
            hint="Only apps in the same place can reach it."
          >
            {places.map((one) => (
              <option key={one.environment.id} value={one.environment.id}>
                {nameOf(one)}
              </option>
            ))}
          </Select>
          <ServerChoice
            teamId={targetOf(place).team_id}
            hint="Only apps on the same server reach it by its name."
            visited={false}
            error={create.error}
          />
          {/* The versions belong to the kind, so another kind starts with its own default. */}
          <Select
            key={engineId}
            label="Version"
            name="version"
            value={version}
            onChange={(event) => setVersion(event.target.value)}
            hint={file ? undefined : 'Later you can only change it to a newer one.'}
          >
            {engine?.versions.map((one) => (
              <option key={one}>{one}</option>
            ))}
          </Select>
          {/* A field with a problem must not stay hidden. */}
          {!file && (
            <details
              open={more}
              onToggle={(event) => setMore(event.currentTarget.open)}
              onInvalidCapture={() => setMore(true)}
            >
              <summary className="cursor-pointer text-muted transition-colors hover:text-text">
                More choices
              </summary>
              <div className="mt-5 flex flex-col gap-5">
                {engine?.has_username && (
                  <Field
                    label="Username"
                    name="username"
                    autoComplete="off"
                    hint="Empty means app."
                    error={create.error}
                  />
                )}
                {engine?.has_database_name && (
                  <Field
                    label="Database name"
                    name="database_name"
                    hint="Empty means app."
                    error={create.error}
                  />
                )}
                <Field
                  label="Password"
                  name="password"
                  type="password"
                  autoComplete="new-password"
                  hint="Empty makes a strong one, which you see once."
                  error={create.error}
                />
                {engineId === 'mongodb' && (
                  <Check
                    label="Transactions and change streams"
                    name="replica_set"
                    hint="Makes it a replica set of one server. Prisma needs this, for example."
                  />
                )}
                <LimitFields
                  key={engineId}
                  engine={engine}
                  version={version}
                  error={create.error}
                />
              </div>
            </details>
          )}
          <Problem error={create.error} fields={shown(engine)} />
          <div className="flex justify-end gap-2 border-t border-line pt-5">
            <Link to="/databases" className={buttonLook('quiet')}>
              Cancel
            </Link>
            <Button type="submit" disabled={create.isPending}>
              Create database
            </Button>
          </div>
        </div>
      </Panel>
    </form>
  )
}

/** Every kind as a card with its mark. They are radio buttons, so the arrow keys work. */
function Kinds(props: {
  engines: Engine[]
  chosen: string | undefined
  choose: (id: string) => void
}) {
  return (
    <fieldset className="min-w-0">
      <legend className="mb-3 font-medium">Kind</legend>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,15rem),1fr))] gap-4 max-md:grid-cols-2 max-md:gap-2">
        {props.engines.map(({ id, name, versions, experimental }) => (
          <label
            key={id}
            className="flex cursor-pointer items-center gap-3 rounded-lg border border-line bg-raised p-5 shadow-card max-md:p-3 transition-colors hover:border-line-strong hover:bg-selected has-checked:border-text has-checked:bg-selected has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-text"
          >
            <input
              type="radio"
              name="engine"
              value={id}
              aria-label={name}
              aria-describedby={`${id}-versions`}
              checked={id === props.chosen}
              onChange={() => props.choose(id)}
              className="sr-only"
            />
            <Tile of={[id, 'database']} />
            <span className="min-w-0">
              <span className="block text-base font-semibold">{name}</span>
              <span id={`${id}-versions`} className="block text-muted max-md:hidden">
                {versionsText(versions)}
                {experimental && ' · Experimental'}
              </span>
            </span>
          </label>
        ))}
      </div>
    </fieldset>
  )
}

const shown = (engine: Engine | undefined) => [
  'name',
  'server_id',
  ...(engine?.is_file ? [] : ['password', ...limitNames]),
  ...(engine?.has_username ? ['username'] : []),
  ...(engine?.has_database_name ? ['database_name'] : []),
]
