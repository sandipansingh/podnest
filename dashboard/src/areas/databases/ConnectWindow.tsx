import { Link } from '@tanstack/react-router'
import { useId, useState } from 'react'
import { api } from '../../api/client'
import type { DatabaseVariable, Service } from '../../api/schema'
import { Button, Load, Problem, Submit } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { box, Check, Select } from '../../ui/fields'
import { Window } from '../../ui/Window'
import { useRefresh } from '../projects/data'
import { canConnect, chosen, hasAddress, partName, useBeside } from './connecting'
import { useConnection } from './data'

type Props = {
  /** The app or the database whose page this is. The window asks for the other one. */
  from: Service
  /** What is connected already, and is not offered again. */
  taken?: string[]
  /** `true` if a person has to approve it first. */
  done?: (waits: boolean) => void
  close: () => void
}

/** Gives an app the address of a database, without anybody copying a password. */
export function ConnectWindow({ from, taken = [], done, close }: Props) {
  const fromApp = from.kind !== 'database'
  const beside = useBeside(from)
  return (
    <Window
      title={fromApp ? `Connect a database to ${from.name}` : `Connect an app to ${from.name}`}
      wide
      close={close}
    >
      <Load query={beside}>
        {(all) => {
          const free = all
            .filter(fromApp ? hasAddress : canConnect)
            .filter(({ id }) => !taken.includes(id))
          if (free.length === 0) return <Nobody from={from} close={close} />
          return <Form from={from} others={free} done={done} close={close} />
        }}
      </Load>
    </Window>
  )
}

function Nobody({ from, close }: Pick<Props, 'from' | 'close'>) {
  const fromApp = from.kind !== 'database'
  return (
    <div className="flex flex-col gap-5">
      <p className="text-muted">
        {fromApp
          ? 'There is no database in the same environment and on the same server yet.'
          : 'There is no other app in the same environment and on the same server.'}{' '}
        {fromApp && (
          <Link
            to="/databases/new"
            search={{ environment: from.environment_id }}
            className="text-text underline underline-offset-4"
          >
            Create a database
          </Link>
        )}
      </p>
      <div className="flex justify-end">
        <Button look="plain" onClick={close}>
          Close
        </Button>
      </div>
    </div>
  )
}

type FormProps = Omit<Props, 'taken'> & { others: Service[] }

function Form({ from, others, done, close }: FormProps) {
  const fromApp = from.kind !== 'database'
  const refresh = useRefresh()
  const [otherId, setOtherId] = useState(others[0]!.id)
  const [nothing, setNothing] = useState(false)
  const [connected, setConnected] = useState(false)
  const other = others.find(({ id }) => id === otherId) ?? others[0]!
  const [app, database] = fromApp ? [from, other] : [other, from]
  const connection = useConnection(database.id)
  const connect = api.useMutation('post', '/databases/{id}/apps', {
    onSuccess: async (answer) => {
      const waits = !('id' in answer)
      if (!waits) offerUndo(`${database.name} is connected to ${app.name}.`, answer)
      done?.(waits)
      setConnected(true)
      await refresh()
      close()
    },
  })
  return (
    <form
      className="flex flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        if (!connection.data) return
        const variables = chosen(form, connection.data.variables)
        setNothing(variables.length === 0)
        if (variables.length === 0) return
        const build_time = form.get('build_time') === 'on'
        connect.mutate({
          params: { path: { id: database.id } },
          body: { service_id: app.id, variables, build_time },
        })
      }}
    >
      <Select
        label={fromApp ? 'Database' : 'App'}
        value={other.id}
        onChange={(event) => {
          setOtherId(event.target.value)
          connect.reset()
        }}
        hint="From the same environment and the same server."
      >
        {others.map((one) => (
          <option key={one.id} value={one.id}>
            {one.database ? `${one.name} (${one.database.engine_name})` : one.name}
          </option>
        ))}
      </Select>
      <p>The app can then read, change and delete everything in this database.</p>
      <Load query={connection}>
        {({ variables }) => (
          <fieldset key={database.id} className="min-w-0">
            <legend className="mb-2 font-medium">What the app gets, as env vars</legend>
            <div className="divide-y divide-line overflow-hidden rounded-md border border-line">
              {variables.map((variable) => (
                <Variable key={variable.part} variable={variable} on={variable.part === 'url'} />
              ))}
            </div>
          </fieldset>
        )}
      </Load>
      {/* The builds of a Compose project get all its env vars. */}
      {app.kind === 'app' && (
        <Check
          name="build_time"
          label="The build sees them too"
          hint="Only if the app needs them while it is built. A build cannot reach the database."
        />
      )}
      <p className="text-muted">
        It is connected with its next deploy. If somebody changes the password, the next deploy or
        restart uses the new one.
      </p>
      <Problem error={nothing ? new Error('Tick at least one.') : connect.error} />
      <div className="flex justify-end gap-2">
        <Button look="quiet" onClick={close}>
          Cancel
        </Button>
        <Submit pending={connect.isPending || connection.isPending} done={connected}>
          Connect
        </Submit>
      </div>
    </form>
  )
}

/** A part to tick, and the name under which the app gets it. */
function Variable({ variable, on }: { variable: DatabaseVariable; on: boolean }) {
  const [ticked, setTicked] = useState(on)
  const id = useId()
  const { part, name } = variable
  return (
    <div className="grid min-h-11 items-center gap-x-4 gap-y-1 px-3 py-2 transition-colors has-checked:bg-raised sm:grid-cols-[10rem_minmax(0,1fr)]">
      <div className="flex items-center gap-2">
        <input
          id={id}
          type="checkbox"
          name={`gets-${part}`}
          checked={ticked}
          onChange={() => setTicked(!ticked)}
          className="accent-button"
        />
        <label htmlFor={id}>{partName(part)}</label>
      </div>
      <input
        name={`name-${part}`}
        aria-label={`Name for: ${partName(part)}`}
        defaultValue={name}
        disabled={!ticked}
        required
        autoComplete="off"
        autoCapitalize="none"
        spellCheck={false}
        className={`h-10 font-mono ${box}`}
        hidden={!ticked}
      />
    </div>
  )
}
