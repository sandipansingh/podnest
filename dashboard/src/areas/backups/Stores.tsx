import { Pencil, PlugZap, Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { BackupStore, Provider, ProviderField, StoreKind } from '../../api/schema'
import { Button, Field, Load, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, Select, TextArea } from '../../ui/fields'
import { Table } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { FormWindow, IconButton, Named } from '../teams/parts'
import { useRefresh, useStoreKinds, useStores } from './data'
import { Tabs } from './parts'
import { CheckResult, useStoreCheck } from './StoreCheck'
import { useTeams } from './teams'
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
  const { results, check } = useStoreCheck()
  return (
    <Screen
      title="Where backups are kept"
      about="A place outside this server keeps them safe when the server is lost."
      actions={
        stores.data &&
        kinds.data &&
        teams.length > 0 && (
          <Button onClick={() => setAdding(true)}>
            <Plus size={16} />
            Add a place
          </Button>
        )
      }
    >
      <Tabs />
      <Problem error={kinds.error} />
      <Load query={stores}>
        {(items) => (
          <StoreTable stores={items} kinds={kinds.data ?? []} results={results} check={check} />
        )}
      </Load>
      {adding && kinds.data && (
        <NewStore
          // A folder of the server is only for those who control the server.
          kinds={kinds.data.filter(({ id }) => id !== 'local' || can('servers.mount'))}
          teams={teams}
          close={() => setAdding(false)}
          added={(id, team_id) => can('backups.update', { team_id }) && check(id)}
        />
      )}
    </Screen>
  )
}

type StoreTableProps = ReturnType<typeof useStoreCheck> & {
  stores: BackupStore[]
  kinds: Provider[]
}

function StoreTable({ stores, kinds, results, check }: StoreTableProps) {
  const [editing, setEditing] = useState<BackupStore>()
  const [removing, setRemoving] = useState<BackupStore>()
  const can = useCan()
  const kindOf = (store: BackupStore) => kinds.find(({ id }) => id === store.kind)
  const kind = editing && kindOf(editing)
  return (
    <>
      <Table
        label="Places for backups"
        rows={stores}
        id={({ id }) => id}
        empty="There is no place for backups yet."
        columns={[
          {
            title: 'Place',
            cell: (store) => (
              <Named
                icon={<Tile name={store.name} size="small" />}
                about={
                  <>
                    {kindOf(store)?.name ?? store.kind}
                    <span className="block pt-1 md:hidden">
                      <Saved store={store} kind={kindOf(store)} />
                    </span>
                    <CheckResult
                      result={
                        results[store.id] ??
                        (store.problem
                          ? { problem: `This place does not work. ${store.problem}` }
                          : undefined)
                      }
                    />
                  </>
                }
              >
                {store.name}
              </Named>
            ),
          },
          {
            title: 'Settings',
            wideOnly: true,
            cell: (store) => <Saved store={store} kind={kindOf(store)} />,
          },
        ]}
        actions={(store) => (
          <>
            {can('backups.update', store) && (
              <IconButton
                icon={PlugZap}
                label={`Check ${store.name}`}
                disabled={results[store.id] === 'running'}
                onClick={() => check(store.id)}
              />
            )}
            {kindOf(store) &&
              can('backups.update', store) &&
              (store.kind !== 'local' || can('servers.mount')) && (
                <IconButton
                  icon={Pencil}
                  label={`Change ${store.name}`}
                  onClick={() => setEditing(store)}
                />
              )}
            {can('backups.delete', store) && (
              <IconButton
                look="danger-soft"
                icon={Trash2}
                label={`Remove ${store.name}`}
                onClick={() => setRemoving(store)}
              />
            )}
          </>
        )}
      />
      {editing && kind && (
        <EditStore
          store={editing}
          kind={kind}
          close={() => setEditing(undefined)}
          moved={() => check(editing.id)}
        />
      )}
      {removing && <RemoveStore store={removing} close={() => setRemoving(undefined)} />}
    </>
  )
}

function RemoveStore({ store, close }: { store: BackupStore; close: () => void }) {
  const refresh = useRefresh()
  const params = { path: { id: store.id } }
  // Nothing happens yet. It says what goes with it, or why it has to stay.
  const plan = api.useQuery(
    'delete',
    '/backup-stores/{id}',
    { params: { ...params, query: { plan: true } } },
    { retry: false, gcTime: 0, staleTime: 0 },
  )
  const warnings = plan.data && 'change' in plan.data ? plan.data.change.warnings : []
  const remove = api.useMutation('delete', '/backup-stores/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${store.name} was removed.`, answer)
      close()
      await Promise.all([refresh('/backup-stores'), refresh('/backups')])
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Remove ${store.name}?`}
      action="Remove place"
      pending={remove.isPending || !plan.data}
      error={remove.error ?? plan.error}
      onConfirm={() => remove.mutate({ params })}
      close={close}
    >
      <p>Podnest forgets this place and its login. Files that are there stay as they are.</p>
      {warnings.map((warning) => (
        <p key={warning}>{warning}</p>
      ))}
    </Confirm>
  )
}

/** What is filled in. A secret one only says that it is saved. */
function Saved({ store, kind }: { store: BackupStore; kind: Provider | undefined }) {
  return (
    <span className="flex flex-wrap gap-x-5 gap-y-1">
      {store.settings.map(({ name, secret, value }) => (
        <span key={name} className="flex flex-wrap gap-x-2">
          <span className="text-muted">
            {kind?.fields.find(({ id }) => id === name)?.name ?? name}
          </span>
          <span className={secret ? '' : 'font-mono text-[13px] leading-[21px] wrap-anywhere'}>
            {secret ? 'saved' : value}
          </span>
        </span>
      ))}
    </span>
  )
}

function NewStore(props: {
  kinds: Provider[]
  teams: { id: string; name: string }[]
  close: () => void
  added: (id: string, teamId: string) => void
}) {
  const { kinds, teams, close, added } = props
  const refresh = useRefresh()
  const [teamId, setTeamId] = useState('')
  const [kindId, setKindId] = useState('')
  const [name, setName] = useState('')
  const [values, setValues] = useState<Values>({})
  const kind = kinds.find(({ id }) => id === kindId) ?? kinds[0]
  const team = teamId || teams[0]?.id
  const create = api.useMutation('post', '/backup-stores', {
    onSuccess: async (answer, { body }) => {
      await refresh('/backup-stores')
      close()
      if ('id' in answer) added(answer.id, body.team_id)
    },
  })
  if (!kind) return <Problem error={new Error('This server knows no places for backups.')} />
  return (
    <FormWindow
      title="Add a place"
      action="Add"
      pending={create.isPending || !team}
      error={create.error}
      fields={shown(kind)}
      close={close}
      send={() => {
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
    </FormWindow>
  )
}

function EditStore(props: {
  store: BackupStore
  kind: Provider
  close: () => void
  /** Another folder, login or address, so it may not work any more. */
  moved: () => void
}) {
  const { store, kind, close, moved } = props
  const refresh = useRefresh()
  const [name, setName] = useState(store.name)
  const [values, setValues] = useState<Values>(() =>
    Object.fromEntries(kind.fields.map(({ id }) => [id, savedValue(store.settings, id)])),
  )
  const [removed, setRemoved] = useState<string[]>([])
  const change = api.useMutation('patch', '/backup-stores/{id}', {
    onSuccess: async (_, { body }) => {
      await refresh('/backup-stores')
      close()
      if (body.settings) moved()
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
    <FormWindow
      title={`Change ${store.name}`}
      action="Save"
      pending={change.isPending}
      error={change.error}
      fields={shown(kind)}
      send={submit}
      close={close}
    >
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
    </FormWindow>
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
  // These have several lines, and a field of one line would join them.
  if (field.id === 'private_key' || field.id === 'certificate') {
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
