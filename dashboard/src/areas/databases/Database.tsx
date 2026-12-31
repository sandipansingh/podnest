import { Link, useNavigate, useParams } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Access } from './Access'
import {
  type Database as Saved,
  nameOf,
  targetOf,
  useChanged,
  useConnection,
  useDatabase,
  useEngines,
  usePlaces,
} from './data'
import { editFrom, isStopped, limitsOf } from './form'
import { LimitFields, limitNames } from './LimitFields'
import { hasSecret, OnlyOnce, Part, StateLabel, Values, Waits } from './parts'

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
              return <Details key={database.id} database={database} place={place} />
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

type Ask = 'stop' | 'restart' | 'delete'

function Details({
  database,
  place,
}: {
  database: Saved
  place: Parameters<typeof nameOf>[0] | undefined
}) {
  const can = useCan()
  const may = (permission: string) => place !== undefined && can(permission, targetOf(place))
  const { id, name } = database
  const { state, problem, engine_name, version } = database.database
  const connection = useConnection(id)
  const engine = useEngines().data?.find((one) => one.id === database.database.engine)
  return (
    <Screen title={name} actions={<StateLabel state={state} />}>
      <p className="text-muted">
        {engine_name} {version}
        {place && ` · ${nameOf(place)}`}
      </p>
      {problem && (
        <p role="alert" className="rounded-sm bg-failed-bg px-3 py-2 text-failed">
          {problem}
        </p>
      )}
      <Actions
        database={database}
        mayUpdate={may('databases.update')}
        mayDelete={may('databases.delete')}
      />
      <Part title="Connect an app">
        <Load query={connection}>
          {(found) => (
            <>
              <p className="text-muted">
                Apps {place ? `in ${nameOf(place)}` : 'in the same environment'} can use this
                address.{' '}
                {found.url_without_password.includes('PASSWORD')
                  ? 'Put the password where it says PASSWORD.'
                  : 'It also needs its token. A new password makes a new token, which you see once.'}
              </p>
              <Values
                of={[
                  ['Address', found.url_without_password],
                  ['Host', found.host],
                  ['Port', found.port],
                  ['Username', found.username],
                  ['Database name', found.database_name],
                ]}
              />
            </>
          )}
        </Load>
      </Part>
      {may('databases.update') && (
        <>
          <Password id={id} name={name} />
          <Access database={database} connection={connection} engine={engine} />
          <Settings database={database} least={engine?.least_memory_mb} />
        </>
      )}
    </Screen>
  )
}

function Actions(props: { database: Saved; mayUpdate: boolean; mayDelete: boolean }) {
  const { id, name, settings } = props.database
  const [ask, setAsk] = useState<Ask>()
  const navigate = useNavigate()
  const changed = useChanged()
  const close = () => setAsk(undefined)
  const params = { params: { path: { id } } }
  const start = api.useMutation('post', '/services/{id}/start', {
    onSuccess: (answer) => changed(`${name} is starting.`, answer),
  })
  const stop = api.useMutation('post', '/services/{id}/stop', {
    onSuccess: async (answer) => {
      await changed(`${name} was stopped.`, answer)
      close()
    },
  })
  const restart = api.useMutation('post', '/services/{id}/restart', {
    onSuccess: async (answer) => {
      await changed(`${name} is restarting.`, answer)
      close()
    },
  })
  const remove = api.useMutation('delete', '/services/{id}', {
    onSuccess: async (answer) => {
      close()
      // With a plan it is still there until someone approves.
      if ('id' in answer) await navigate({ to: '/databases' })
      await changed(`${name} was deleted.`, answer)
    },
  })
  const waits = [start, stop, restart, remove].some(({ data }) => data && !('id' in data))
  // What a person chose. The state can also be a failure to do so.
  const stopped = isStopped(settings)

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap gap-2">
        {props.mayUpdate && stopped && (
          <Button disabled={start.isPending} onClick={() => start.mutate(params)}>
            Start
          </Button>
        )}
        {props.mayUpdate && !stopped && (
          <>
            <Button look="plain" onClick={() => setAsk('restart')}>
              Restart
            </Button>
            <Button look="plain" onClick={() => setAsk('stop')}>
              Stop
            </Button>
          </>
        )}
        {props.mayDelete && (
          <Button look="plain" onClick={() => setAsk('delete')}>
            Delete
          </Button>
        )}
      </div>
      <Problem error={start.error} />
      {waits && <Waits />}
      {ask === 'restart' && (
        <Confirm
          title={`Restart ${name}?`}
          action="Restart"
          pending={restart.isPending}
          error={restart.error}
          onConfirm={() => restart.mutate(params)}
          close={close}
        >
          Apps lose the database for a moment.
        </Confirm>
      )}
      {ask === 'stop' && (
        <Confirm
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
      {ask === 'delete' && (
        <Confirm
          title={`Delete ${name}?`}
          action="Delete"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate(params)}
          close={close}
        >
          It stops, and apps that use it stop working. Its data stays in the bin for 7 days, and you
          can restore it until then.
        </Confirm>
      )}
    </div>
  )
}

function Password({ id, name }: { id: string; name: string }) {
  const [own, setOwn] = useState<string>()
  const changed = useChanged()
  // `gcTime` forgets the password when this page is closed.
  const change = api.useMutation('post', '/databases/{id}/password', {
    gcTime: 0,
    onSuccess: async (answer) => {
      await changed(`The password of ${name} was changed.`, answer)
      setOwn(undefined)
    },
  })
  const made = change.data
  return (
    <Part title="Password">
      {made && 'id' in made && hasSecret(made) && (
        <OnlyOnce made={made}>
          <Button look="plain" onClick={change.reset}>
            I copied it
          </Button>
        </OnlyOnce>
      )}
      {made && !('id' in made) && <Waits />}
      <form
        className="flex w-full max-w-sm flex-col items-start gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          change.reset()
          setOwn(String(new FormData(event.currentTarget).get('password') ?? ''))
        }}
      >
        <Field
          label="New password"
          name="password"
          type="password"
          autoComplete="new-password"
          hint="Empty makes a strong one, which you see once. The saved password is never shown."
          error={change.error}
        />
        <Button look="plain" type="submit">
          Change password
        </Button>
      </form>
      {own !== undefined && (
        <Confirm
          title={`Change the password of ${name}?`}
          action="Change password"
          pending={change.isPending}
          error={change.error}
          onConfirm={() =>
            change.mutate({ params: { path: { id } }, body: own ? { password: own } : {} })
          }
          close={() => setOwn(undefined)}
        >
          The database restarts. Apps with the old password cannot connect until you give them the
          new one.
        </Confirm>
      )}
    </Part>
  )
}

function Settings({ database, least }: { database: Saved; least: number | undefined }) {
  const { id, name } = database
  const [edit, setEdit] = useState<ReturnType<typeof editFrom>>()
  const [same, setSame] = useState(false)
  const changed = useChanged()
  const save = api.useMutation('patch', '/services/{id}', {
    onSuccess: async (answer) => {
      await changed(`${name} was changed.`, answer)
      setEdit(undefined)
    },
  })
  const send = (body: NonNullable<typeof edit>) => save.mutate({ params: { path: { id } }, body })
  return (
    <Part title="Settings">
      <form
        // After a save or an undo, the fields show what is saved now.
        key={JSON.stringify([name, database.settings])}
        className="flex w-full max-w-sm flex-col items-start gap-4 *:w-full"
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
        <Field
          label="Name"
          name="name"
          required
          defaultValue={name}
          hint="The address for apps stays the same."
          error={save.error}
        />
        <LimitFields now={limitsOf(database.settings)} least={least} error={save.error} />
        {!edit && <Problem error={save.error} fields={['name', ...limitNames]} />}
        {same && <output>Nothing is different.</output>}
        {save.data && !('id' in save.data) && <Waits />}
        <div>
          <Button look="plain" type="submit" disabled={save.isPending}>
            Save
          </Button>
        </div>
      </form>
      {edit && (
        <Confirm
          title={`Change the limits of ${name}?`}
          action="Save and restart"
          pending={save.isPending}
          error={save.error}
          onConfirm={() => send(edit)}
          close={() => setEdit(undefined)}
        >
          The database restarts, so apps lose it for a moment.
        </Confirm>
      )}
    </Part>
  )
}
