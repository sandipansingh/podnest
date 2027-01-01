import {
  CornerUpRight,
  Download as DownloadIcon,
  RotateCcw,
  ShieldCheck,
  Square,
  Trash2,
} from 'lucide-react'
import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { Backup, BackupStore } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Check, Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { List } from '../../ui/Table'
import { time, When } from '../teams/parts'
import {
  backupName,
  type Source,
  mayDownload,
  mayMove,
  only,
  targetsOf,
  type useBackups,
  useRefresh,
} from './data'
import { downloadUrl, readHint, saveFile } from './file'
import { More, MoreItem, SourceOptions, SourceTile } from './parts'
import {
  canBeChecked,
  canBeStopped,
  checkLines,
  checkWarning,
  failures,
  leftOutText,
  mainStatus,
  reasons,
  restoreProblem,
  restoredText,
  restoreWarning,
  sizeText,
  stopLines,
  timeText,
} from './words'

type CopiesProps = {
  backups: ReturnType<typeof useBackups>
  sources: Map<string, Source>
  stores: BackupStore[]
  /** On the page of one database there is no need to name it in every row. */
  ofOne?: boolean
  empty: string
}

/** One row for each copy, the newest first. */
export function Copies({ backups, sources, stores, ofOne, empty }: CopiesProps) {
  return (
    <Load query={backups}>
      {({ pages }) => {
        const all = pages.flatMap((page) => page.items)
        if (all.length === 0) return <Empty>{empty}</Empty>
        return (
          <div className="flex flex-col gap-4">
            <List label="Backups">
              {all.map((backup) => (
                <Copy
                  key={backup.id}
                  backup={backup}
                  sources={sources}
                  store={stores.find(({ id }) => id === backup.store_id)}
                  ofOne={ofOne}
                />
              ))}
            </List>
            <Problem error={backups.error} />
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
          </div>
        )
      }}
    </Load>
  )
}

const columns = {
  one: 'md:grid-cols-[minmax(0,1fr)_7rem_5rem_11rem_8.5rem]',
  all: 'md:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_5rem_11rem_8.5rem]',
}

function Copy(props: {
  backup: Backup
  sources: Map<string, Source>
  store: BackupStore | undefined
  ofOne: boolean | undefined
}) {
  const { backup, sources, store, ofOne } = props
  const [asks, setAsks] = useState<'restore' | 'elsewhere' | 'download' | 'stop' | 'delete'>()
  const can = useCan()
  const refresh = useRefresh()
  const check = api.useMutation('post', '/backups/{id}/verify', {
    onSettled: () => refresh('/backups'),
  })
  const own = backup.of_podnest === true
  const whole = backup.service_id ? sources.get(backup.service_id) : undefined
  const source = whole && only(whole, backup.part)
  const place = source ?? { team_id: store?.team_id ?? '' }
  const at = timeText(backup.created_at)
  const name = backupName(backup, sources)
  const status = mainStatus(backup)
  const warning = checkWarning(backup)
  const restored = restoredText(backup)
  const leftOut = backup.state === 'done' && leftOutText(backup.left_out)
  const about = [
    ofOne && backup.part && `Only the database ${backup.part}`,
    reasons[backup.reason],
    store && `kept in ${store.name}`,
    backup.expires_at && `deleted after ${time(backup.expires_at)}`,
  ]
    .filter(Boolean)
    .join(', ')
  const mayRestore = !own && can('backups.restore', place) && !restoreProblem(backup)
  const mayElsewhere = mayRestore && mayMove(can, place)
  // One that failed its check is not offered like a good one.
  const mayStart = source ? mayRestore : mayElsewhere
  const restoreFirst = mayStart && !warning
  // In line with the name, which stands after the picture.
  const under = ofOne ? '' : 'pl-11'
  const mayCheck = can('backups.verify', place) && canBeChecked(backup, source)
  const mayDelete =
    can('backups.delete', place) && (backup.state === 'done' || backup.state === 'failed')
  // No other program can read the copy of a database inside a project.
  const mayTake = !own && !backup.part && backup.state === 'done' && mayDownload(can, place)
  const mayStop = can('backups.create', place) && canBeStopped(backup)
  const close = () => setAsks(undefined)
  return (
    <li className="flex flex-col gap-2 px-5 py-3 transition-colors hover:bg-raised">
      <div
        className={`flex flex-wrap items-center gap-x-2 gap-y-2 md:grid md:gap-x-4 ${ofOne ? columns.one : columns.all}`}
      >
        <div className="flex min-w-0 items-start gap-3 max-md:w-full">
          {!ofOne && <SourceTile source={source} podnest={own} />}
          <div className="min-w-0 wrap-anywhere">
            <p className="font-medium">{ofOne ? time(backup.created_at) : name}</p>
            <p className="text-muted">{about}</p>
            <div aria-live="polite">{restored && <p className="text-live">{restored}</p>}</div>
          </div>
        </div>
        <div className="text-muted">
          {!ofOne && <p className="text-text max-md:hidden">{time(backup.created_at)}</p>}
          <When at={backup.created_at} />
        </div>
        <p className="text-right tabular-nums">
          {backup.size_bytes != null && sizeText(backup.size_bytes)}
        </p>
        <div
          aria-live="polite"
          title={backup.verified_at ? `Checked on ${time(backup.verified_at)}` : undefined}
        >
          <Status look={status.look}>{status.word}</Status>
        </div>
        <div
          className={`flex items-center gap-1 md:justify-end ${restoreFirst ? 'max-md:w-full' : 'max-md:ml-auto'}`}
        >
          {restoreFirst && (
            <Button
              look="warn-soft"
              aria-label={`Restore the backup of ${name} from ${at}`}
              onClick={() => setAsks(source ? 'restore' : 'elsewhere')}
            >
              <RotateCcw size={14} />
              Restore
            </Button>
          )}
          {mayStop && (
            <Button
              look="plain"
              aria-label={`Stop the backup of ${name} from ${at}`}
              onClick={() => setAsks('stop')}
            >
              <Square size={14} />
              Stop
            </Button>
          )}
          {(mayCheck ||
            mayTake ||
            mayDelete ||
            (source && mayElsewhere) ||
            (mayStart && !restoreFirst)) && (
            <More label={`More for the backup of ${name} from ${at}`}>
              {mayCheck && (
                <MoreItem
                  disabled={check.isPending}
                  onClick={() => check.mutate({ params: { path: { id: backup.id } } })}
                >
                  <ShieldCheck size={16} className="text-muted" />
                  Check now
                </MoreItem>
              )}
              {mayRestore && !restoreFirst && source && (
                <MoreItem look="warn" onClick={() => setAsks('restore')}>
                  <RotateCcw size={16} />
                  Restore anyway
                </MoreItem>
              )}
              {mayElsewhere && (source || !restoreFirst) && (
                <MoreItem onClick={() => setAsks('elsewhere')}>
                  <CornerUpRight size={16} className="text-muted" />
                  Restore into another service
                </MoreItem>
              )}
              {mayTake && (
                <MoreItem onClick={() => setAsks('download')}>
                  <DownloadIcon size={16} className="text-muted" />
                  Download
                </MoreItem>
              )}
              {mayDelete && (
                <MoreItem look="danger" onClick={() => setAsks('delete')}>
                  <Trash2 size={16} />
                  Delete
                </MoreItem>
              )}
            </More>
          )}
        </div>
      </div>
      {failures(backup).map(({ word, detail }) => (
        <p key={word} className={`text-failed wrap-anywhere ${under}`}>
          {word}: <span className="font-mono text-[13px]">{detail}</span>
        </p>
      ))}
      {leftOut && <p className={`text-warn wrap-anywhere ${under}`}>{leftOut}</p>}
      {warning && (
        <p role="alert" className={`text-failed ${under}`}>
          {warning}
        </p>
      )}
      {/* A check that was on its way already is no longer a problem once it has passed. */}
      <Problem error={status.look === 'live' ? undefined : check.error} />
      {asks === 'restore' && source && <Restore backup={backup} source={source} close={close} />}
      {asks === 'elsewhere' && (
        <RestoreElsewhere
          backup={backup}
          name={name}
          from={at}
          targets={targetsOf(sources, source, place.team_id, backup.part).filter((one) =>
            mayMove(can, one),
          )}
          close={close}
        />
      )}
      {asks === 'download' && (
        <Download backup={backup} source={source} name={name} from={at} close={close} />
      )}
      {asks === 'stop' && <Stop backup={backup} source={source} name={name} close={close} />}
      {asks === 'delete' && <Delete backup={backup} name={name} from={at} close={close} />}
    </li>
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
      look="warn"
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
          hint="Only if it is too broken to be copied. Nobody can take this back."
          checked={!copy}
          onChange={(event) => setCopy(!event.target.checked)}
        />
      )}
    </Confirm>
  )
}

/** Puts the data into another service, such as a new one after the first was removed. */
function RestoreElsewhere(props: {
  backup: Backup
  name: string
  from: string
  targets: Source[]
  close: () => void
}) {
  const { backup, name, from, targets, close } = props
  const refresh = useRefresh()
  // Nothing is chosen at first, because what is chosen gets replaced.
  const [into, setInto] = useState('')
  const target = targets.find(({ id }) => id === into)
  const params = { path: { id: backup.id }, query: { into } }
  const plan = api.useQuery(
    'post',
    '/backups/{id}/restore',
    { params: { ...params, query: { into, plan: true } } },
    { enabled: into !== '', retry: false, gcTime: 0, staleTime: 0, refetchOnWindowFocus: false },
  )
  const seen =
    into !== '' && !plan.isFetching && plan.data && 'change' in plan.data
      ? plan.data.change
      : undefined
  const restore = api.useMutation('post', '/backups/{id}/restore', {
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  return (
    <Confirm
      look="warn"
      title="Restore into another service?"
      action={target ? `Restore into ${target.name}` : 'Restore'}
      // Nobody may replace data without having seen what is lost.
      pending={!seen || restore.isPending}
      error={restore.error}
      onConfirm={() => restore.mutate({ params })}
      close={close}
    >
      <p>
        This is the backup of {name} from {from}.
      </p>
      {targets.length === 0 ? (
        <p>There is nothing else of this kind in the team. Make a new one first, then come back.</p>
      ) : (
        <Select
          label="Where the data goes"
          value={into}
          onChange={(event) => {
            restore.reset()
            setInto(event.target.value)
          }}
        >
          <option value="">Choose one</option>
          <SourceOptions sources={targets} />
        </Select>
      )}
      <div aria-live="polite" className="flex flex-col gap-2 empty:hidden">
        {into !== '' && plan.isFetching && <p className="text-muted">Looking at it…</p>}
        {into !== '' && !plan.isFetching && <Problem error={plan.error} />}
        {seen &&
          [...seen.warnings, ...(backup.verified_at ? [] : checkLines(backup))].map((line) => (
            <p key={line}>{line}</p>
          ))}
      </div>
    </Confirm>
  )
}

function Download(props: {
  backup: Backup
  source: Source | undefined
  name: string
  from: string
  close: () => void
}) {
  const { backup, source, name, from, close } = props
  const hint = readHint(source)
  // Asked first, because a browser would save the text of an error as the file.
  const start = useMutation({
    mutationFn: () =>
      client.GET('/backups/{id}/download', {
        params: { path: { id: backup.id }, query: { check: true } },
      }),
    onSuccess: () => {
      saveFile(downloadUrl(backup.id))
      close()
    },
  })
  return (
    <Confirm
      look="warn"
      title={`Download the backup of ${name}?`}
      action="Download"
      pending={start.isPending}
      error={start.error}
      onConfirm={() => start.mutate()}
      close={close}
    >
      <p>
        The file holds all data from {from}, and it is not encrypted. Whoever has it can read it.
      </p>
      {hint && (
        <div className="flex flex-col gap-2">
          <p>{hint.what}</p>
          {hint.command && (
            <code className="rounded-md bg-raised px-3 py-2 font-mono text-[13px] wrap-anywhere">
              {hint.command}
            </code>
          )}
        </div>
      )}
      <p>The history of the team shows that you downloaded it.</p>
    </Confirm>
  )
}

function Stop(props: {
  backup: Backup
  source: Source | undefined
  name: string
  close: () => void
}) {
  const { backup, source, name, close } = props
  const refresh = useRefresh()
  const stop = api.useMutation('post', '/backups/{id}/stop', {
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  return (
    <Confirm
      look="warn"
      title={`Stop the backup of ${name}?`}
      action="Stop backup"
      pending={stop.isPending}
      error={stop.error}
      onConfirm={() => stop.mutate({ params: { path: { id: backup.id } } })}
      close={close}
    >
      {stopLines(backup, source).map((line) => (
        <p key={line}>{line}</p>
      ))}
    </Confirm>
  )
}

function Delete(props: { backup: Backup; name: string; from: string; close: () => void }) {
  const { backup, name, from, close } = props
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/backups/{id}', {
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Delete the backup of ${name}?`}
      action="Delete backup"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: backup.id } } })}
      close={close}
    >
      <p>The backup from {from} is gone for good. Nobody can bring it back.</p>
    </Confirm>
  )
}
