import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Backup, BackupStore } from '../../api/schema'
import { Button, Empty, Load, Problem, Screen } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Check, Select } from '../../ui/fields'
import {
  type Source,
  backupName,
  useBackups,
  useMayCreate,
  useRefresh,
  useSources,
  useStores,
} from './data'
import { Form, Item, List, StatusWord, Tabs } from './parts'
import {
  backupStatus,
  canBeChecked,
  checkStatus,
  checkWarning,
  reasons,
  restoreProblem,
  restoreStatus,
  restoreWarning,
  sizeText,
  timeText,
} from './words'

export default function Backups() {
  const backups = useBackups()
  const stores = useStores()
  const sources = useSources()
  const may = useMayCreate(sources.data)
  const [adding, setAdding] = useState(false)
  const all = backups.data?.pages.flatMap((page) => page.items) ?? []
  // Until the server can do it, there is nothing to press.
  const ready = backups.data && stores.data && sources.data
  return (
    <Screen
      title="Backups"
      actions={
        ready &&
        !adding &&
        may.length > 0 && <Button onClick={() => setAdding(true)}>Back up now</Button>
      }
    >
      <Tabs />
      {adding && stores.data && sources.data && (
        <BackUpNow stores={stores.data} sources={may} close={() => setAdding(false)} />
      )}
      <Load query={backups}>
        {() => (
          <Load query={sources}>
            {(found) =>
              all.length === 0 ? (
                <Empty>There are no backups yet.</Empty>
              ) : (
                <List>
                  {all.map((backup) => (
                    <Row
                      key={backup.id}
                      backup={backup}
                      sources={found}
                      store={stores.data?.find(({ id }) => id === backup.store_id)}
                    />
                  ))}
                </List>
              )
            }
          </Load>
        )}
      </Load>
      {all.length > 0 && <Problem error={backups.error} />}
      {backups.hasNextPage && (
        <Button
          look="plain"
          className="self-start"
          disabled={backups.isFetchingNextPage}
          onClick={() => backups.fetchNextPage()}
        >
          Show older backups
        </Button>
      )}
    </Screen>
  )
}

function Row(props: {
  backup: Backup
  sources: Map<string, Source>
  store: BackupStore | undefined
}) {
  const { backup, sources, store } = props
  const [restoring, setRestoring] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const can = useCan()
  const refresh = useRefresh()
  const check = api.useMutation('post', '/backups/{id}/verify', {
    onSettled: () => refresh('/backups'),
  })
  const source = backup.service_id ? sources.get(backup.service_id) : undefined
  const place = source ?? { team_id: store?.team_id ?? '' }
  const time = timeText(backup.created_at)
  const name = backupName(backup, sources)
  const states = [backupStatus(backup), checkStatus(backup), restoreStatus(backup)]
  const facts = [
    reasons[backup.reason],
    backup.size_bytes != null && sizeText(backup.size_bytes),
    store && `Kept in ${store.name}`,
    backup.verified_at && `Checked on ${timeText(backup.verified_at)}`,
    backup.expires_at && `Deleted after ${timeText(backup.expires_at)}`,
  ]
  const problem = restoreProblem(backup, source)
  const warning = checkWarning(backup)
  return (
    <Item
      actions={
        <>
          {can('backups.verify', place) && canBeChecked(backup, source) && (
            <Button
              look="plain"
              aria-label={`Check the backup of ${name} from ${time} now`}
              disabled={check.isPending}
              onClick={() => check.mutate({ params: { path: { id: backup.id } } })}
            >
              Check now
            </Button>
          )}
          {can('backups.restore', place) && !problem && (
            <Button
              look="plain"
              aria-label={`Restore the backup of ${name} from ${time}`}
              onClick={() => setRestoring(true)}
            >
              Restore
            </Button>
          )}
          {can('backups.delete', place) &&
            (backup.state === 'done' || backup.state === 'failed') && (
              <Button
                look="plain"
                aria-label={`Delete the backup of ${name} from ${time}`}
                onClick={() => setDeleting(true)}
              >
                Delete
              </Button>
            )}
        </>
      }
    >
      <p className="font-medium">{name}</p>
      <p>{time}</p>
      <div aria-live="polite" className="flex flex-col gap-1">
        <p className="flex flex-wrap gap-2">
          {states.map((status, index) => (
            <StatusWord key={index} status={status} />
          ))}
        </p>
        {states.map(
          (status, index) =>
            status?.detail && (
              <p key={index}>
                {status.word}: {status.detail}
              </p>
            ),
        )}
      </div>
      {warning && (
        <p role="alert" className="rounded-sm bg-failed-bg px-3 py-2 text-failed">
          {warning}
        </p>
      )}
      <Problem error={check.error} />
      <p className="text-muted">{facts.filter(Boolean).join(' · ')}</p>
      {backup.state === 'done' && problem && <p className="text-muted">{problem}</p>}
      {restoring && source && (
        <Restore backup={backup} source={source} close={() => setRestoring(false)} />
      )}
      {deleting && (
        <Delete backup={backup} name={name} time={time} close={() => setDeleting(false)} />
      )}
    </Item>
  )
}

function Restore(props: { backup: Backup; source: Source; close: () => void }) {
  const { backup, source, close } = props
  const refresh = useRefresh()
  const [now] = useState(Date.now)
  const [copy, setCopy] = useState(true)
  const restore = api.useMutation('post', '/backups/{id}/restore', {
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  const { title, lines } = restoreWarning(backup, source, now, copy)
  return (
    <Confirm
      title={title}
      action={`Restore ${source.name}`}
      pending={restore.isPending}
      error={restore.error}
      onConfirm={() =>
        restore.mutate({
          params: { path: { id: backup.id }, query: copy ? {} : { without_copy: true } },
        })
      }
      close={close}
    >
      {lines.map((line) => (
        <p key={line}>{line}</p>
      ))}
      {backup.restore?.state === 'failed' && (
        <Check
          label="Do not save the data of now first"
          hint="Only if the database is too broken to be copied. Nobody can take this back."
          checked={!copy}
          onChange={(event) => setCopy(!event.target.checked)}
        />
      )}
    </Confirm>
  )
}

function Delete(props: { backup: Backup; name: string; time: string; close: () => void }) {
  const { backup, name, time, close } = props
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/backups/{id}', {
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  return (
    <Confirm
      title={`Delete the backup of ${name}?`}
      action="Delete backup"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: backup.id } } })}
      close={close}
    >
      <p>The backup from {time} is gone for good. Nobody can bring it back.</p>
    </Confirm>
  )
}

function BackUpNow(props: { stores: BackupStore[]; sources: Source[]; close: () => void }) {
  const { sources, close } = props
  const refresh = useRefresh()
  const [serviceId, setServiceId] = useState(sources[0]?.id ?? '')
  const [storeId, setStoreId] = useState('')
  const team = sources.find(({ id }) => id === serviceId)?.team_id
  const stores = props.stores.filter((store) => !team || store.team_id === team)
  const store = stores.find(({ id }) => id === storeId) ?? stores[0]
  const create = api.useMutation('post', '/backups', {
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  return (
    <Form
      label="Back up now"
      submit={() => store && create.mutate({ body: { service_id: serviceId, store_id: store.id } })}
    >
      <Select
        label="Database"
        name="service_id"
        value={serviceId}
        error={create.error}
        onChange={(event) => setServiceId(event.target.value)}
      >
        {sources.map((source) => (
          <option key={source.id} value={source.id}>
            {source.label}
          </option>
        ))}
      </Select>
      <StoreSelect stores={stores} value={store?.id} error={create.error} choose={setStoreId} />
      <Problem error={create.error} fields={['service_id', 'store_id']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={create.isPending || !store}>
          Back up now
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </Form>
  )
}

export function StoreSelect(props: {
  stores: BackupStore[]
  value: string | undefined
  error: unknown
  choose: (id: string) => void
}) {
  if (props.stores.length === 0) {
    return (
      <p>
        There is no place for backups yet.{' '}
        <Link to="/backups/stores" className="underline">
          Add one first
        </Link>
      </p>
    )
  }
  return (
    <Select
      label="Where to keep it"
      name="store_id"
      value={props.value}
      error={props.error}
      onChange={(event) => props.choose(event.target.value)}
    >
      {props.stores.map((store) => (
        <option key={store.id} value={store.id}>
          {store.name}
        </option>
      ))}
    </Select>
  )
}
