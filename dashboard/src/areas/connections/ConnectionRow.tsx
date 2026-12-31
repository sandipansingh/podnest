import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Connection } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import {
  changedSettings,
  type Group,
  needsSecrets,
  providerOf,
  savedValues,
  statusOf,
} from './form'
import { ProviderFields } from './ProviderFields'

type Props = {
  connection: Connection
  groups: Group[]
  /** Only if the person is in several teams. */
  team: string | undefined
}

export function ConnectionRow({ connection, groups, team }: Props) {
  const [open, setOpen] = useState<'change' | 'delete'>()
  const can = useCan()
  const place = { team_id: connection.team_id }
  const { name } = connection
  const status = statusOf(connection.status)
  const provider = providerOf(groups, connection.kind, connection.provider)
  const close = () => setOpen(undefined)
  if (open === 'change') {
    return <ChangeForm connection={connection} groups={groups} close={close} />
  }
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="mr-auto min-w-0">
        <p className="break-words">{name}</p>
        <p className="text-muted">
          {[provider?.name ?? connection.provider, team].filter(Boolean).join(' · ')}
          {' · '}
          <span className={status.look}>{status.text}</span>
        </p>
      </div>
      {can('connections.update', place) && (
        <Button look="plain" aria-label={`Change ${name}`} onClick={() => setOpen('change')}>
          Change
        </Button>
      )}
      {can('connections.delete', place) && (
        <Button look="plain" aria-label={`Delete ${name}`} onClick={() => setOpen('delete')}>
          Delete
        </Button>
      )}
      {open === 'delete' && <Delete connection={connection} close={close} />}
    </div>
  )
}

function ChangeForm({ connection, groups, close }: Omit<Props, 'team'> & { close: () => void }) {
  const [name, setName] = useState(connection.name)
  const [values, setValues] = useState(() => savedValues(connection))
  const refresh = useRefresh()
  // `gcTime` forgets the typed secrets when the form is closed.
  const save = api.useMutation('patch', '/connections/{id}', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(`${name.trim()} was changed.`, answer)
      close()
      await refresh()
    },
  })
  const { error } = save
  // Without a description of the provider, only the name can be changed.
  const provider = providerOf(groups, connection.kind, connection.provider)
  const fields = provider?.fields ?? []
  const settings = changedSettings(connection, fields, values)
  const renamed = name.trim() !== connection.name
  const nothing = !renamed && Object.keys(settings).length === 0
  const saved = connection.settings.filter((field) => field.secret).map((field) => field.name)
  return (
    <form
      aria-label={`Change ${connection.name}`}
      className="flex max-w-lg flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({
          params: { path: { id: connection.id } },
          body: { ...(renamed && { name }), settings },
        })
      }}
    >
      <Field
        ref={focus}
        label="Name"
        name="name"
        required
        value={name}
        onChange={(event) => setName(event.target.value)}
        error={error}
      />
      <ProviderFields
        fields={fields}
        values={values}
        change={setValues}
        error={error}
        saved={saved}
        again={needsSecrets(fields, settings)}
      />
      <Problem error={error} fields={['name', ...fields.map((field) => field.id)]} />
      <div className="flex gap-2">
        <Button type="submit" disabled={nothing || save.isPending}>
          Save
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

function Delete({ connection, close }: { connection: Connection; close: () => void }) {
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/connections/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${connection.name} was deleted.`, answer)
      close()
      await refresh()
    },
  })
  return (
    <Confirm
      title={`Delete the connection ${connection.name}?`}
      action="Delete connection"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: connection.id } } })}
      close={close}
    >
      <p>Podnest forgets its saved access. Nothing changes at the provider itself.</p>
    </Confirm>
  )
}
