import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { BackupStore, Provider, ProviderField, StoreKind } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, Select, TextArea } from '../../ui/fields'
import { useRefresh, useStoreKinds, useStores } from './data'
import { useTeams } from './teams'
import { Form, Item, List, Tabs } from './parts'
import {
  type Values,
  changedSettings,
  isSaved,
  mustFill,
  newSettings,
  savedValue,
} from './settings'

export default function Stores() {
  const stores = useStores()
  const kinds = useStoreKinds()
  const can = useCan()
  const teams = useTeams().filter(({ id }) => can('backups.create', { team_id: id }))
  const [adding, setAdding] = useState(false)
  return (
    <Screen
      title="Where backups are kept"
      actions={
        stores.data &&
        !adding &&
        teams.length > 0 && <Button onClick={() => setAdding(true)}>Add a place</Button>
      }
    >
      <Tabs />
      {adding && (
        <Load query={kinds}>
          {(found) => (
            <NewStore
              // A folder of the server is only for those who control the server.
              kinds={found.filter(({ id }) => id !== 'local' || can('servers.mount'))}
              teams={teams}
              close={() => setAdding(false)}
            />
          )}
        </Load>
      )}
      <Load query={stores}>
        {(items) =>
          items.length === 0 ? (
            <Empty>There is no place for backups yet.</Empty>
          ) : (
            <List>
              {items.map((store) => (
                <Row key={store.id} store={store} kinds={kinds.data ?? []} />
              ))}
            </List>
          )
        }
      </Load>
    </Screen>
  )
}

function Row({ store, kinds }: { store: BackupStore; kinds: Provider[] }) {
  const [editing, setEditing] = useState(false)
  const can = useCan()
  const refresh = useRefresh()
  const kind = kinds.find(({ id }) => id === store.kind)
  const remove = api.useMutation('delete', '/backup-stores/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${store.name} was deleted.`, answer)
      await refresh('/backup-stores')
    },
  })
  if (editing && kind) {
    return (
      <Item>
        <EditStore store={store} kind={kind} close={() => setEditing(false)} />
      </Item>
    )
  }
  return (
    <Item
      actions={
        <>
          {kind &&
            can('backups.update', store) &&
            (store.kind !== 'local' || can('servers.mount')) && (
              <Button
                look="plain"
                aria-label={`Change ${store.name}`}
                onClick={() => setEditing(true)}
              >
                Change
              </Button>
            )}
          {can('backups.delete', store) && (
            <Button
              look="plain"
              aria-label={`Delete ${store.name}`}
              disabled={remove.isPending}
              onClick={() => remove.mutate({ params: { path: { id: store.id } } })}
            >
              Delete
            </Button>
          )}
        </>
      }
    >
      <p className="font-medium">{store.name}</p>
      <p className="text-muted">{kind?.name ?? store.kind}</p>
      <dl className="text-muted">
        {store.settings.map(({ name, secret, value }) => (
          <div key={name} className="flex flex-wrap gap-x-2">
            <dt>{kind?.fields.find(({ id }) => id === name)?.name ?? name}:</dt>
            <dd>{secret ? 'saved' : value}</dd>
          </div>
        ))}
      </dl>
      <Problem error={remove.error} />
    </Item>
  )
}

function NewStore(props: {
  kinds: Provider[]
  teams: { id: string; name: string }[]
  close: () => void
}) {
  const { kinds, teams, close } = props
  const refresh = useRefresh()
  const [teamId, setTeamId] = useState('')
  const [kindId, setKindId] = useState('')
  const [name, setName] = useState('')
  const [values, setValues] = useState<Values>({})
  const kind = kinds.find(({ id }) => id === kindId) ?? kinds[0]
  const team = teamId || teams[0]?.id
  const create = api.useMutation('post', '/backup-stores', {
    onSuccess: async () => {
      await refresh('/backup-stores')
      close()
    },
  })
  if (!kind) return <Problem error={new Error('This server knows no places for backups.')} />
  return (
    <Form
      label="Add a place"
      submit={() => {
        if (!team) return
        const settings = newSettings(kind.fields, values)
        create.mutate({ body: { team_id: team, kind: kind.id as StoreKind, name, settings } })
      }}
    >
      {teams.length > 1 && (
        <Select
          label="Team"
          name="team_id"
          value={team}
          error={create.error}
          onChange={(event) => setTeamId(event.target.value)}
        >
          {teams.map(({ id, name: title }) => (
            <option key={id} value={id}>
              {title}
            </option>
          ))}
        </Select>
      )}
      <Select
        label="Kind"
        name="kind"
        value={kind.id}
        error={create.error}
        onChange={(event) => {
          setKindId(event.target.value)
          setValues({})
          create.reset()
        }}
      >
        {kinds.map(({ id, name: title, experimental }) => (
          <option key={id} value={id}>
            {experimental ? `${title} (experimental)` : title}
          </option>
        ))}
      </Select>
      {kind.experimental && (
        <p className="text-muted">
          Experimental: this was not tried with a real account yet. Check your first backup.
        </p>
      )}
      <Field
        label="Name"
        name="name"
        required
        value={name}
        error={create.error}
        onChange={(event) => setName(event.target.value)}
      />
      {kind.fields.map((field) => (
        <Setting
          key={`${kind.id} ${field.id}`}
          field={field}
          value={values[field.id] ?? ''}
          required={field.required}
          error={create.error}
          change={(value) => setValues({ ...values, [field.id]: value })}
        />
      ))}
      <Problem error={create.error} fields={shown(kind)} />
      <Buttons action="Add" disabled={create.isPending || !team} close={close} />
    </Form>
  )
}

function EditStore(props: { store: BackupStore; kind: Provider; close: () => void }) {
  const { store, kind, close } = props
  const refresh = useRefresh()
  const [name, setName] = useState(store.name)
  const [values, setValues] = useState<Values>(() =>
    Object.fromEntries(kind.fields.map(({ id }) => [id, savedValue(store.settings, id)])),
  )
  const [removed, setRemoved] = useState<string[]>([])
  const change = api.useMutation('patch', '/backup-stores/{id}', {
    onSuccess: async () => {
      await refresh('/backup-stores')
      close()
    },
  })
  const submit = () => {
    const settings = changedSettings(kind.fields, store.settings, values, removed)
    const renamed = name !== store.name
    if (!settings && !renamed) return close()
    change.mutate({
      params: { path: { id: store.id } },
      body: { ...(renamed && { name }), ...(settings && { settings }) },
    })
  }
  return (
    <Form label={`Change ${store.name}`} submit={submit}>
      <Field
        label="Name"
        name="name"
        required
        value={name}
        error={change.error}
        onChange={(event) => setName(event.target.value)}
      />
      {kind.fields.map((field) => {
        const saved = field.secret && isSaved(store.settings, field.id)
        const gone = removed.includes(field.id)
        const required = mustFill(field, kind.fields, store.settings, values, removed)
        return (
          <div key={field.id} className="flex flex-col gap-2">
            {!gone && (
              <Setting
                field={field}
                value={values[field.id] ?? ''}
                required={required}
                note={
                  saved
                    ? required
                      ? 'Fill it in again, because another setting changed.'
                      : 'Saved. Leave it empty to keep it.'
                    : undefined
                }
                error={change.error}
                change={(value) => setValues({ ...values, [field.id]: value })}
              />
            )}
            {saved && !field.required && (
              <Check
                label={`Remove the saved ${field.name.toLowerCase()}`}
                checked={gone}
                onChange={(event) =>
                  setRemoved(
                    event.target.checked
                      ? [...removed, field.id]
                      : removed.filter((id) => id !== field.id),
                  )
                }
              />
            )}
          </div>
        )
      })}
      <Problem error={change.error} fields={shown(kind)} />
      <Buttons action="Save" disabled={change.isPending} close={close} />
    </Form>
  )
}

/** The fields that show their own error. */
const shown = (kind: Provider) => ['team_id', 'kind', 'name', ...kind.fields.map(({ id }) => id)]

function Setting(props: {
  field: ProviderField
  value: string
  required: boolean
  note?: string | undefined
  error: unknown
  change: (value: string) => void
}) {
  const { field, value, required, note, error, change } = props
  const common = {
    label: required ? field.name : `${field.name} (optional)`,
    name: field.id,
    hint: note ?? field.help,
    required,
    value,
    error,
  }
  // A key file has several lines, and a password field would join them.
  if (field.id === 'private_key') {
    return <TextArea {...common} onChange={(event) => change(event.target.value)} />
  }
  return (
    <Field
      {...common}
      type={field.secret ? 'password' : 'text'}
      autoComplete={field.secret ? 'new-password' : 'off'}
      onChange={(event) => change(event.target.value)}
    />
  )
}

function Buttons(props: { action: string; disabled: boolean; close: () => void }) {
  return (
    <div className="flex gap-2">
      <Button type="submit" disabled={props.disabled}>
        {props.action}
      </Button>
      <Button look="plain" onClick={props.close}>
        Cancel
      </Button>
    </div>
  )
}
