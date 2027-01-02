import { Link } from '@tanstack/react-router'
import { Archive, Clock, Ellipsis } from 'lucide-react'
import { type ComponentProps, type ReactNode, useEffect, useId, useRef, useState } from 'react'
import { api } from '../../api/client'
import type { BackupPlan, BackupStore } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Select } from '../../ui/fields'
import { useNow } from '../../ui/now'
import { Tabs as TabLinks } from '../../ui/Tabs'
import { Tile } from '../../ui/Tile'
import { FormWindow, time } from '../teams/parts'
import {
  hasFiles,
  only as onlyPart,
  PODNEST,
  type Source,
  sourceName,
  storeFor,
  useAdvice,
  useDatabases,
  useRefresh,
} from './data'
import { describe } from './schedule'
import { nextPlan, nextText } from './words'

export const Tabs = () => (
  <TabLinks
    label="Backups"
    tabs={[
      { to: '/backups', title: 'Backups' },
      { to: '/backups/plans', title: 'Plans' },
      { to: '/at-risk', title: 'What you would lose' },
      { to: '/backups/stores', title: 'Where they are kept' },
    ]}
  />
)

/** The picture of what a backup or a plan is for. */
export function SourceTile({ source, podnest }: { source?: Source | undefined; podnest: boolean }) {
  return podnest ? (
    <Tile name="Podnest" size="small" />
  ) : (
    <Tile of={[source?.engine, source?.kind ?? 'database']} size="small" />
  )
}

/** The bar on top: when the next backup starts, and the buttons for it. */
export function NextBar(props: {
  plans: BackupPlan[]
  /** Names what the next plan is for. Leave it out where all of them are for the same. */
  sources?: Map<string, Source>
  children?: ReactNode
}) {
  const { plans, sources } = props
  const now = useNow()
  const next = nextPlan(plans)
  const at = next?.next_run_at
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-3 rounded-lg border border-line bg-raised px-5 py-4 shadow-card">
      <Clock size={20} className="shrink-0 text-muted max-md:self-start" />
      <div className="min-w-0 flex-1 wrap-anywhere">
        {next && at ? (
          <>
            <p className="text-muted">
              Next backup{' '}
              <time
                dateTime={new Date(at).toISOString()}
                title={time(at)}
                className="font-medium text-text"
              >
                {nextText(at, now)}
              </time>
            </p>
            <p className="text-muted">
              {describe(next.schedule)} ({next.time_zone})
              {sources && `, ${sourceName(next, sources)}`}
            </p>
          </>
        ) : (
          <>
            <p className="font-medium">Nothing is backed up by itself</p>
            <p className="text-muted">
              {plans.length > 0
                ? 'Every plan is switched off.'
                : 'Make a plan, and it runs by itself.'}
            </p>
          </>
        )}
      </div>
      <div className="flex flex-wrap gap-2 max-md:w-full">{props.children}</div>
    </div>
  )
}

/** More than the longest menu needs, in pixels. */
const ROOM = 200

/** The button with three dots, for what is needed less often. */
export function More({ label, children }: { label: string; children: ReactNode }) {
  const id = useId()
  const button = useRef<HTMLButtonElement>(null)
  const list = useRef<HTMLDivElement>(null)
  // It lies over everything and does not move along, so it closes when the page moves.
  useEffect(() => {
    const close = () => list.current?.hidePopover()
    window.addEventListener('scroll', close, { capture: true, passive: true })
    return () => window.removeEventListener('scroll', close, { capture: true })
  }, [])
  const place = () => {
    const box = button.current?.getBoundingClientRect()
    if (!box || !list.current) return
    // Near the end of the window it opens upwards, or its last lines cannot be reached.
    const up = window.innerHeight - box.bottom < ROOM && box.top > ROOM
    list.current.style.top = up ? 'auto' : `${box.bottom + 4}px`
    list.current.style.bottom = up ? `${window.innerHeight - box.top + 4}px` : 'auto'
    // On a phone the button is at the left, and a menu to the left of it would be cut off.
    const width = document.documentElement.clientWidth
    const left = box.right < width / 2
    list.current.style.left = left ? `${box.left}px` : 'auto'
    list.current.style.right = left ? 'auto' : `${width - box.right}px`
  }
  return (
    <>
      <Button
        ref={button}
        look="quiet"
        className="size-8 px-0"
        aria-label={label}
        title={label}
        popoverTarget={id}
      >
        <Ellipsis size={16} />
      </Button>
      <div
        ref={list}
        id={id}
        popover="auto"
        onBeforeToggle={place}
        className="fixed inset-auto m-0 min-w-44 rounded-md border border-line-strong bg-raised p-1 text-text shadow-over transition-opacity duration-150 motion-safe:starting:opacity-0"
      >
        {children}
      </div>
    </>
  )
}

/** `danger` for a delete, as with `Button`. */
export function MoreItem({
  look,
  onClick,
  ...props
}: ComponentProps<'button'> & { look?: 'danger' | 'warn' }) {
  const color =
    look === 'danger'
      ? 'text-failed hover:bg-failed-bg'
      : look === 'warn'
        ? 'text-building hover:bg-building-bg'
        : 'hover:bg-selected'
  return (
    <button
      type="button"
      className={`flex w-full cursor-pointer items-center gap-2 rounded-sm px-3 py-2 text-left -outline-offset-2 transition-colors ${color}`}
      onClick={(event) => {
        event.currentTarget.closest<HTMLElement>('[popover]')?.hidePopover()
        onClick?.(event)
      }}
      {...props}
    />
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
  const problem = props.stores.find(({ id }) => id === props.value)?.problem
  return (
    <Select
      label="Where to keep it"
      hint={problem ? `This place did not work when it was last tried. ${problem}` : undefined}
      name="store_id"
      value={props.value}
      error={props.error}
      onChange={(event) => props.choose(event.target.value)}
    >
      {props.stores.map((store) => (
        <option key={store.id} value={store.id}>
          {store.problem ? `${store.name} (does not work)` : store.name}
        </option>
      ))}
    </Select>
  )
}

/** What to back up, or where a backup goes. */
export function SourceSelect(props: {
  label?: string
  name?: string
  sources: Source[]
  value: string
  error: unknown
  choose: (id: string) => void
}) {
  return (
    <Select
      label={props.label ?? 'What to back up'}
      name={props.name ?? 'service_id'}
      value={props.value}
      error={props.error}
      onChange={(event) => props.choose(event.target.value)}
    >
      <SourceOptions sources={props.sources} />
    </Select>
  )
}

/** All volumes of a project, or only one of its databases. Nothing for all that has none inside. */
export function PartSelect(props: {
  source: Source | undefined
  value: string
  error: unknown
  choose: (part: string) => void
}) {
  const databases = useDatabases(props.source)
  if (databases.length === 0) return null
  return (
    <Select
      label="What of it"
      name="part"
      value={props.value}
      error={props.error}
      onChange={(event) => props.choose(event.target.value)}
    >
      <option value="">The files of all its volumes</option>
      {databases.map(({ name, engine }) => (
        <option key={name} value={name}>
          Only the database {name} ({engine}), while everything runs
        </option>
      ))}
    </Select>
  )
}

/** Databases apart from what has files, as both can have the same names. */
export function SourceOptions({ sources }: { sources: Source[] }) {
  const groups = {
    Databases: sources.filter(({ kind }) => kind === 'database'),
    'Files in the volumes of': sources.filter(hasFiles),
    'This Podnest': sources.filter(({ id }) => id === PODNEST),
  }
  return Object.entries(groups).map(
    ([title, items]) =>
      items.length > 0 && (
        <optgroup key={title} label={title}>
          {items.map(({ id, label }) => (
            <option key={id} value={id}>
              {label}
            </option>
          ))}
        </optgroup>
      ),
  )
}

/** What to know before a backup or a plan is made, in the words of the server. */
export function Advice({
  of,
}: {
  of: Pick<ReturnType<typeof useAdvice>, 'warnings' | 'nothing' | 'error'>
}) {
  return (
    <div aria-live="polite" className="flex flex-col gap-2 text-muted empty:hidden">
      {of.nothing && <Problem error={of.error} />}
      {of.warnings.map((warning) => (
        <p key={warning}>{warning}</p>
      ))}
    </div>
  )
}

export const PodnestHint = ({ id }: { id: string }) =>
  id === PODNEST && (
    <p className="text-muted">Projects, settings, people and saved passwords, encrypted.</p>
  )

export function BackUpNow(props: {
  stores: BackupStore[]
  sources: Source[]
  /** For one that is already chosen. */
  only?: Source
  close: () => void
}) {
  const { only, close } = props
  const sources = only ? [only] : props.sources
  const refresh = useRefresh()
  const [serviceId, setServiceId] = useState(sources[0]?.id ?? '')
  const [part, setPart] = useState('')
  const [storeId, setStoreId] = useState('')
  const whole = sources.find(({ id }) => id === serviceId)
  const source = whole && onlyPart(whole, part)
  const team = source?.team_id
  const stores = props.stores.filter((store) => !team || store.team_id === team)
  const store = storeFor(stores, storeId)
  const advice = useAdvice(source, store?.id)
  const create = api.useMutation('post', '/backups', {
    onSuccess: async () => {
      await refresh('/backups')
      close()
    },
  })
  return (
    <FormWindow
      title={only ? `Back up ${only.name} now` : 'Back up now'}
      action="Start backup"
      pending={create.isPending || !store || advice.isFetching || advice.nothing}
      error={create.error}
      fields={['service_id', 'part', 'store_id']}
      send={() =>
        store &&
        create.mutate({
          body: { service_id: serviceId, store_id: store.id, ...(part && { part }) },
        })
      }
      close={close}
    >
      {!only && (
        <SourceSelect
          sources={sources}
          value={serviceId}
          error={create.error}
          choose={(id) => {
            setServiceId(id)
            setPart('')
          }}
        />
      )}
      <PartSelect source={whole} value={part} error={create.error} choose={setPart} />
      <PodnestHint id={serviceId} />
      <StoreSelect stores={stores} value={store?.id} error={create.error} choose={setStoreId} />
      <Advice of={advice} />
    </FormWindow>
  )
}

export const BackUpButton = ({ onClick }: { onClick: () => void }) => (
  <Button onClick={onClick}>
    <Archive size={16} />
    Back up now
  </Button>
)
