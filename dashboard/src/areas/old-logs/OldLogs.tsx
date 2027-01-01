import { keepPreviousData } from '@tanstack/react-query'
import { Download, Search } from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { OldLogs as Kept, Stream } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { DayField } from '../../ui/DayField'
import { box } from '../../ui/fields'
import { Choice, control } from '../logs/Choice'
import { forFile } from '../logs/clean'
import { download } from '../logs/download'
import type { Filter } from '../logs/lines'
import { LogRows } from '../logs/LogRows'
import { Keeping } from './Keeping'
import { range, searchedTo, TIMES, together } from './pages'

export type Of = {
  service: {
    id: string
    name: string
    kind?: string
    project_id: string
    environment_id: string
  }
  /** The name of one service in a Compose file. */
  part?: string
  /** For the file name of a download, such as `my-shop`. */
  name: string
}

/** What a service wrote before, also in versions that are gone. */
export function OldLogs(props: Of) {
  const { service } = props
  const kept = api.useQuery('get', '/services/{id}/old-logs', {
    params: { path: { id: service.id } },
  })
  const project = api.useQuery('get', '/projects/{id}', {
    params: { path: { id: service.project_id } },
  })
  const can = useCan()
  const place = project.data && {
    team_id: project.data.team_id,
    project_id: service.project_id,
    environment_id: service.environment_id,
  }
  const mayChange = place !== undefined && can('services.update', place) && can('logs.read', place)
  return (
    <Load query={kept}>
      {(state) => (
        <div className="flex flex-col gap-4">
          <Keeping service={service} kept={state} mayChange={mayChange} />
          {(state.on || state.bytes > 0) && (
            // Another part starts with an empty search.
            <Lines key={props.part} {...props} kept={state} />
          )}
        </div>
      )}
    </Load>
  )
}

const STREAMS: [value: Stream, text: string][] = [
  ['out', 'Normal output'],
  ['err', 'Error output'],
]

const moment = new Intl.DateTimeFormat('en-GB', {
  day: 'numeric',
  month: 'short',
  hour: '2-digit',
  minute: '2-digit',
})

/** A rare text can be far back. After so many empty answers, the person decides. */
const GO_ON_ALONE = 5

/** Only the last of quick changes, so that not every key asks the server. */
function useSettled<T>(value: T, wait: number) {
  const [settled, setSettled] = useState(value)
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), wait)
    return () => clearTimeout(timer)
  }, [value, wait])
  return settled
}

function Lines({ service, part, name, kept }: Of & { kept: Kept }) {
  const [text, setText] = useState('')
  const [stream, setStream] = useState<Stream | null>(null)
  const [time, setTime] = useState<{ choice: string | null; since: number }>({
    choice: null,
    since: 0,
  })
  const [from, setFrom] = useState('')
  const [to, setTo] = useState('')
  const search = useSettled(text.trim(), 350)
  const query = {
    ...(search && { search }),
    ...(stream && { stream }),
    ...(part && { source: part }),
    ...range(time.choice, time.since, from, to),
  }
  const lines = api.useInfiniteQuery(
    'get',
    '/services/{id}/old-logs/lines',
    { params: { path: { id: service.id }, query } },
    {
      pageParamName: 'after',
      initialPageParam: null,
      getNextPageParam: (last: { next?: string | null }) => last.next ?? undefined,
      placeholderData: keepPreviousData,
      // Reading all pages again would take long, and older lines do not change.
      refetchOnWindowFocus: false,
      staleTime: Infinity,
      gcTime: 0,
    },
  )
  const pages = lines.data?.pages
  const all = useMemo(() => together(pages ?? [], part !== undefined), [pages, part])
  // What is marked in the lines, and where scrolling starts again at the newest one.
  const filter = useMemo<Filter>(
    () => ({ search, stream, source: null, since: null }),
    [search, stream],
  )
  const { hasNextPage, isFetching, fetchNextPage } = lines
  const nothingYet = all.shown.length === 0
  const goOn = nothingYet && hasNextPage && !isFetching && (pages?.length ?? 0) < GO_ON_ALONE
  useEffect(() => {
    if (goOn && !lines.isError) void fetchNextPage()
  }, [goOn, fetchNextPage, lines.isError])

  const reached = searchedTo(pages ?? [])
  const filtered = Object.keys(query).some((key) => key !== 'source')
  return (
    <div className="flex h-[65dvh] min-h-96 flex-col gap-3">
      <Problem error={lines.error} />
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-lg border border-line bg-panel">
        <div className="flex flex-wrap items-center gap-2 border-b border-line p-3">
          <Choice
            label="Output"
            all="All output"
            value={stream}
            options={STREAMS}
            onChoose={(chosen) => setStream(chosen as Stream | null)}
          />
          <div className="relative min-w-48 flex-1 max-md:order-first max-md:basis-full">
            <Search
              size={16}
              className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-muted"
            />
            <input
              type="search"
              aria-label="Search older logs"
              placeholder="Search older logs"
              maxLength={200}
              value={text}
              onChange={(event) => setText(event.target.value)}
              className={`w-full pr-3 pl-9 placeholder:text-muted ${control}`}
            />
          </div>
          <Choice
            label="Time"
            all="Any time"
            value={time.choice}
            options={TIMES}
            onChoose={(choice) => setTime({ choice, since: Date.now() })}
          />
          <Button
            look="plain"
            aria-label="Download these lines"
            title="Download these lines"
            className="size-9 px-0!"
            disabled={nothingYet}
            onClick={() => download(`${name}-older`, forFile(all.shown))}
          >
            <Download size={16} />
          </Button>
          {time.choice === 'own' && (
            <div className="flex basis-full flex-wrap gap-2 motion-safe:animate-pop">
              <Moment label="From" value={from} usual="00:00" max={to} change={setFrom} />
              <Moment label="To" value={to} usual="23:59" min={from} change={setTo} />
            </div>
          )}
        </div>
        <LogRows
          lines={all}
          filter={filter}
          empty={emptyText({ busy: isFetching, on: kept.on, filtered, more: hasNextPage })}
          marksErrors
          hidesErr={service.kind === 'database'}
        >
          <output className="ml-auto truncate tabular-nums">
            {isFetching ? 'Searching…' : countText(all.shown.length, reached, hasNextPage)}
          </output>
          {hasNextPage && (
            <Button
              look="quiet"
              className="h-7 shrink-0 px-2"
              disabled={isFetching}
              onClick={() => fetchNextPage()}
            >
              Go further back
            </Button>
          )}
        </LogRows>
      </div>
    </div>
  )
}

function countText(count: number, reached: number | undefined, more: boolean) {
  const lines = `${count.toLocaleString('en')} ${count === 1 ? 'line' : 'lines'}`
  if (reached === undefined) return lines
  return more ? `${lines}, back to ${moment.format(reached)}` : `${lines}, all searched`
}

function emptyText(state: { busy: boolean; on: boolean; filtered: boolean; more: boolean }) {
  if (state.busy) return ''
  if (state.more) return 'Nothing found so far. Go further back to look at older lines.'
  if (state.filtered) return 'No saved line fits.'
  return state.on
    ? 'Nothing is saved yet. New lines are here a few seconds after they were written.'
    : 'Nothing is saved.'
}

/** A day with a time. Without a time, the whole day counts. */
function Moment(props: {
  label: string
  /** Such as `2026-12-31T10:00`, or empty. */
  value: string
  usual: string
  min?: string
  max?: string
  change: (value: string) => void
}) {
  const { label, value, usual, min, max, change } = props
  const [day = '', time = usual] = value.split('T')
  return (
    <div className="flex min-w-72 flex-1 items-center gap-2 max-md:min-w-full">
      <span aria-hidden="true" className="w-10 shrink-0 text-muted">
        {label}
      </span>
      <DayField
        label={label}
        value={day}
        min={min?.slice(0, 10)}
        max={max?.slice(0, 10)}
        choose={(chosen) => change(chosen && `${chosen}T${time}`)}
      />
      <div className="w-32 shrink-0">
        <input
          type="time"
          aria-label={`${label}, time`}
          value={day && time}
          disabled={!day}
          onChange={(event) => change(`${day}T${event.target.value || usual}`)}
          className={`h-9 scheme-dark ${box}`}
        />
      </div>
    </div>
  )
}
