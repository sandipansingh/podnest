import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Backup, BackupStore } from '../../api/schema'
import { Button, Empty, Load, Problem, Screen } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Select } from '../../ui/fields'
import {
  type Source,
  sourceName,
  useBackups,
  useMayCreate,
  useRefresh,
  useSources,
  useStores,
} from './data'
import { Form, Item, List, SourceOptions, StatusWord, Tabs } from './parts'
import {
  backupStatus,
  checkStatus,
  isChecking,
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
        (may.podnest || may.sources.length > 0) && (
          <Button onClick={() => setAdding(true)}>Back up now</Button>
        )
      }
    >
      <Tabs />
      {adding && stores.data && sources.data && (
        <BackUpNow
          stores={stores.data}
          sources={may.sources}
          podnest={may.podnest}
          close={() => setAdding(false)}
        />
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
  const can = useCan()
  const refresh = useRefresh()
  const check = api.useMutation('post', '/backups/{id}/verify', {
    onSuccess: () => refresh('/backups'),
  })
  const source = backup.service_id ? sources.get(backup.service_id) : undefined
  const place = source ?? { team_id: store?.team_id ?? '' }
  const time = timeText(backup.created_at)
  const name = sourceName(backup.service_id, sources)
  const states = [backupStatus(backup), checkStatus(backup), restoreStatus(backup)]
  const facts = [
    reasons[backup.reason],
    backup.size_bytes != null && sizeText(backup.size_bytes),
    store && `Kept in ${store.name}`,
    backup.expires_at && `Deleted after ${timeText(backup.expires_at)}`,
  ]
  const problem = restoreProblem(backup, source)
  return (
    <Item
      actions={
        backup.state === 'done' && (
          <>
            {can('backups.verify', place) && (
              <Button
                look="plain"
                aria-label={`Check the backup of ${name} from ${time}`}
                disabled={check.isPending || isChecking(backup)}
                onClick={() => check.mutate({ params: { path: { id: backup.id } } })}
              >
                Check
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
          </>
        )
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
      <p className="text-muted">{facts.filter(Boolean).join(' · ')}</p>
      {backup.state === 'done' && problem && <p className="text-muted">{problem}</p>}
      <Problem error={check.error} />
      {restoring && source && (
        <Restore backup={backup} source={source} close={() => setRestoring(false)} />
      )}
    </Item>
  )
}

function Restore(props: { backup: Backup; source: Source; close: () => void }) {
  const { backup, source, close } = props
  const refresh = useRefresh()
  const [now] = useState(Date.now)
  const restore = api.useMutation('post', '/backups/{id}/restore', {
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  const { title, lines } = restoreWarning(backup, source, now)
  return (
    <Confirm
      title={title}
      action={`Restore ${source.name}`}
      pending={restore.isPending}
      error={restore.error}
      onConfirm={() => restore.mutate({ params: { path: { id: backup.id } } })}
      close={close}
    >
      {lines.map((line) => (
        <p key={line}>{line}</p>
      ))}
    </Confirm>
  )
}

function BackUpNow(props: {
  stores: BackupStore[]
  sources: Source[]
  podnest: boolean
  close: () => void
}) {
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
      submit={() =>
        store && create.mutate({ body: { service_id: serviceId || null, store_id: store.id } })
      }
    >
      <Select
        label="What to back up"
        name="service_id"
        value={serviceId}
        error={create.error}
        onChange={(event) => setServiceId(event.target.value)}
      >
        <SourceOptions sources={sources} podnest={props.podnest} />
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
