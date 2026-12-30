import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import {
  type Engine,
  nameOf,
  type Place,
  targetOf,
  useChanged,
  useConnection,
  useEngines,
  usePlaces,
} from './data'
import { newFrom } from './form'
import { LimitFields, limitNames } from './LimitFields'
import { linkButton, MadePassword, Part, Waits } from './parts'
import { Pick } from './Pick'

export default function NewDatabase() {
  const places = usePlaces()
  const engines = useEngines()
  const can = useCan()
  return (
    <Screen title="New database">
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
          return <Load query={engines}>{(kinds) => <Form places={allowed} engines={kinds} />}</Load>
        }}
      </Load>
    </Screen>
  )
}

function Form({ places, engines }: { places: Place[]; engines: Engine[] }) {
  const wanted = new URLSearchParams(window.location.search).get('environment')
  const [engineId, setEngineId] = useState(engines[0]?.id)
  const [more, setMore] = useState(false)
  const engine = engines.find((one) => one.id === engineId)
  const changed = useChanged()
  const create = api.useMutation('post', '/services', {
    onSuccess: (answer, { body }) => changed(`${body.name} was created.`, answer),
    onError: () => setMore(true),
  })
  const made = create.data

  if (made && !('id' in made)) return <Waits />
  if (made) return <Created id={made.id} password={made.password} />
  return (
    <form
      className="flex max-w-sm flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        create.mutate({ body: newFrom(new FormData(event.currentTarget)) })
      }}
    >
      <Field
        label="Name"
        name="name"
        required
        hint="Apps reach it under this name, so its address stays the same later."
        error={create.error}
      />
      <Pick
        label="Project"
        name="environment_id"
        defaultValue={places.find((one) => one.environment.id === wanted)?.environment.id}
        hint="Only apps in the same place can reach it."
      >
        {places.map((place) => (
          <option key={place.environment.id} value={place.environment.id}>
            {nameOf(place)}
          </option>
        ))}
      </Pick>
      <Pick
        label="Kind"
        name="engine"
        value={engineId}
        onChange={(event) => setEngineId(event.target.value)}
      >
        {engines.map(({ id, name, experimental }) => (
          <option key={id} value={id}>
            {name}
            {experimental && ' (experimental)'}
          </option>
        ))}
      </Pick>
      {/* The versions belong to the kind, so another kind starts with its own default. */}
      <Pick key={engineId} label="Version" name="version" hint="It cannot be changed later.">
        {engine?.versions.map((version) => (
          <option key={version}>{version}</option>
        ))}
      </Pick>
      {/* A field with a problem must not stay hidden. */}
      <details
        open={more}
        onToggle={(event) => setMore(event.currentTarget.open)}
        onInvalidCapture={() => setMore(true)}
      >
        <summary className="cursor-pointer">More choices</summary>
        <div className="mt-4 flex flex-col gap-4">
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
          <LimitFields least={engine?.least_memory_mb} error={create.error} />
        </div>
      </details>
      <Problem error={create.error} fields={shown(engine)} />
      <div className="flex gap-2">
        <Button type="submit" disabled={create.isPending}>
          Create database
        </Button>
        <Link to="/databases" className="px-3 py-1.5">
          Cancel
        </Link>
      </div>
    </form>
  )
}

const shown = (engine: Engine | undefined) => [
  'name',
  'password',
  ...limitNames,
  ...(engine?.has_username ? ['username'] : []),
  ...(engine?.has_database_name ? ['database_name'] : []),
]

function Created({ id, password }: { id: Service['id']; password: string | null | undefined }) {
  const connection = useConnection(id)
  return (
    <Part title="Your database is being started">
      {password && <MadePassword password={password} url={connection.data?.url_without_password} />}
      <Link to="/databases/$serviceId" params={{ serviceId: id }} className={linkButton}>
        Open the database
      </Link>
    </Part>
  )
}
