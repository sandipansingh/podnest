import { useState } from 'react'
import { api } from '../../api/client'
import type { Connection } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { changedSettings, type Group, needsSecrets, providerOf, savedValues } from './form'
import { ProviderFields } from './ProviderFields'
import { WebhookAddress } from './WebhookAddress'

type Props = { connection: Connection; close: () => void }

export function ChangeConnection({ connection, groups, close }: Props & { groups: Group[] }) {
  const [name, setName] = useState(connection.name)
  const [values, setValues] = useState(() => savedValues(connection))
  const refresh = useRefresh()
  // `gcTime` forgets the typed secrets when the form is closed.
  const save = api.useMutation('patch', '/connections/{id}', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(`${name.trim()} was changed.`, answer)
      // First, or a form that is opened again at once would begin with the old values.
      await refresh()
      close()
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
      className="flex flex-col gap-5"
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
      <WebhookAddress connection={connection} hasSecret={saved.includes('hook_secret')} />
      <Problem error={error} fields={['name', ...fields.map((field) => field.id)]} />
      <div className="flex justify-end gap-2">
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
        <Button type="submit" disabled={nothing || save.isPending}>
          Save
        </Button>
      </div>
    </form>
  )
}

export function DeleteConnection({ connection, close }: Props) {
  const refresh = useRefresh()
  const path = { id: connection.id }
  const plan = api.useQuery(
    'delete',
    '/connections/{id}',
    { params: { path, query: { plan: true } } },
    // What still needs it can change, so it is never shown from before.
    { retry: false, gcTime: 0, staleTime: 0, refetchOnWindowFocus: false },
  )
  const warnings = plan.data && 'change' in plan.data ? plan.data.change.warnings : []
  const remove = api.useMutation('delete', '/connections/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${connection.name} was deleted.`, answer)
      close()
      await refresh()
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Delete the connection ${connection.name}?`}
      action="Delete connection"
      pending={remove.isPending || plan.isLoading}
      error={remove.error ?? plan.error}
      onConfirm={() => remove.mutate({ params: { path } })}
      close={close}
    >
      <p>Podnest forgets its saved access. Nothing changes at the provider itself.</p>
      <div aria-live="polite" className="flex flex-col gap-2 wrap-anywhere">
        {warnings.map((warning) => (
          <p key={warning}>{warning}</p>
        ))}
      </div>
    </Confirm>
  )
}
