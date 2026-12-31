import { useQueryClient } from '@tanstack/react-query'
import { ChevronDown, Download, Pause, Play, Search } from 'lucide-react'
import { useEffect, useReducer, useState } from 'react'
import { client, codeOf } from '../../api/client'
import type { Stream } from '../../api/schema'
import { Button, Planned, Problem } from '../../ui'
import { forFile } from './clean'
import { type Connection, follow, type Open } from './follow'
import { type Filter, LogLines } from './lines'
import { LogRows } from './LogRows'

type Props = {
  /**
   * Whose log: an app's, the build log of a deploy, or with `part` the one of a service in a
   * Compose file.
   */
  of: { service: string; part?: string } | { deploy: string }
  /** For the file name of a download, such as `my-shop`. */
  name: string
  /** Takes the height of the box around it. */
  fill?: boolean
}

/** How often new lines are drawn at most. */
const DRAW_MS = 100

const STREAMS: Record<Stream, string> = {
  out: 'Normal output',
  err: 'Error output',
  podnest: 'Podnest',
}

const WORDS = {
  connecting: 'Connecting…',
  live: 'Live',
  lost: 'Connection lost. Trying again…',
  ended: 'The log is complete.',
  refused: 'Stopped',
}

const MINUTE = 60_000
const TIMES: [value: string, text: string][] = [
  [`${5 * MINUTE}`, 'Last 5 minutes'],
  [`${30 * MINUTE}`, 'Last 30 minutes'],
  [`${60 * MINUTE}`, 'Last hour'],
  [`${24 * 60 * MINUTE}`, 'Last 24 hours'],
]

/** A live log with search, filters, pause and download. Its text is never read as HTML. */
export function LiveLog(props: Props) {
  // Another log starts with an empty view.
  return <View key={JSON.stringify(props.of)} {...props} />
}

const opener =
  (of: Props['of']): Open =>
  async ({ lastId, signal }) => {
    const options = {
      parseAs: 'stream',
      signal,
      headers: { accept: 'text/event-stream', ...(lastId && { 'last-event-id': lastId }) },
    } as const
    const { data } =
      'service' in of
        ? await client.GET('/services/{id}/logs', {
            ...options,
            params: { path: { id: of.service }, query: { service: of.part } },
          })
        : await client.GET('/deploys/{id}/logs', {
            ...options,
            params: { path: { id: of.deploy } },
          })
    if (!data) throw new Error('The answer is empty.')
    return data
  }

/** Reads the log as long as it is on screen. */
function useLog(of: Props['of']) {
  const queries = useQueryClient()
  const [lines] = useState(() => new LogLines())
  const [open, setOpen] = useState(() => opener(of))
  const [connection, setConnection] = useState<Connection>({ state: 'connecting' })
  const [, draw] = useReducer((count: number) => count + 1, 0)

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined
    const stop = lines.subscribe(() => {
      timer ??= setTimeout(() => {
        timer = undefined
        draw()
      }, DRAW_MS)
    })
    return () => {
      stop()
      clearTimeout(timer)
    }
  }, [lines])

  useEffect(() => {
    lines.connectedAgain()
    return follow(open, {
      add: (some) => lines.add(some),
      connectedAgain: () => lines.connectedAgain(),
      change: (now) => {
        setConnection(now)
        // Asking who is signed in leads to the sign-in page.
        if (now.state === 'refused' && codeOf(now.error) === 'signed_out') {
          void queries.invalidateQueries({ queryKey: ['get', '/me'] })
        }
      },
    })
  }, [lines, open, queries])

  return { lines, connection, tryAgain: () => setOpen(() => opener(of)), draw }
}

function View({ of, name, fill }: Props) {
  const { lines, connection, tryAgain, draw } = useLog(of)
  const [filter, setFilter] = useState<Filter>({
    search: '',
    stream: null,
    source: null,
    since: null,
  })
  const [time, setTime] = useState<string | null>(null)
  const { state } = connection

  const change = (some: Partial<Filter>) => {
    const next = { ...filter, ...some }
    setFilter(next)
    lines.filter(next)
  }

  if (state === 'refused' && codeOf(connection.error) === 'not_built_yet') return <Planned />
  return (
    <div className={`flex flex-col gap-3 ${fill ? 'h-full' : 'h-[65dvh] min-h-96'}`}>
      {connection.state === 'refused' && (
        <div className="flex flex-col items-start gap-3">
          <Problem error={connection.error} />
          <Button look="plain" onClick={tryAgain}>
            Try again
          </Button>
        </div>
      )}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-lg border border-line bg-panel">
        <div className="flex flex-wrap items-center gap-2 border-b border-line p-3">
          <Choice
            label="Output"
            all="All output"
            value={filter.stream}
            options={Object.entries(STREAMS)}
            onChoose={(stream) => change({ stream: stream as Stream | null })}
          />
          <div className="relative min-w-48 flex-1 max-md:order-first max-md:basis-full">
            <Search
              size={16}
              className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-muted"
            />
            <input
              type="search"
              aria-label="Search"
              placeholder="Search this log"
              value={filter.search}
              onChange={(event) => change({ search: event.target.value })}
              className={`w-full pr-3 pl-9 placeholder:text-muted ${control}`}
            />
          </div>
          {lines.sources.length > 1 && (
            <Choice
              label="From"
              all="Everywhere"
              value={filter.source}
              options={lines.sources.map((source) => [source, source])}
              onChoose={(source) => change({ source })}
            />
          )}
          {/* A build is short, and long over when somebody reads its log. */}
          {'service' in of && (
            <Choice
              label="Time"
              all="Any time"
              value={time}
              options={TIMES}
              onChoose={(chosen) => {
                setTime(chosen)
                change({ since: chosen === null ? null : Date.now() - Number(chosen) })
              }}
            />
          )}
          {state !== 'ended' && (
            <Button
              look="plain"
              className="h-9"
              onClick={() => {
                if (lines.paused) lines.resume()
                else lines.pause()
                draw()
              }}
            >
              {lines.paused ? <Play size={16} /> : <Pause size={16} />}
              {lines.paused ? 'Resume' : 'Pause'}
            </Button>
          )}
          <Button
            look="plain"
            aria-label="Download"
            title="Download"
            className="size-9 px-0!"
            disabled={lines.shown.length === 0}
            onClick={() => download(name, forFile(lines.shown))}
          >
            <Download size={16} />
          </Button>
        </div>
        <LogRows
          lines={lines}
          filter={filter}
          empty={emptyText(lines, state)}
          marksErrors={'service' in of}
        >
          <p className="ml-auto truncate tabular-nums">{countText(lines)}</p>
          {/* Only the state is read out loud. The numbers change all the time. */}
          <output className="flex shrink-0 items-center gap-1.5">
            {state === 'live' && (
              <span aria-hidden="true" className="size-1.5 rounded-full bg-live" />
            )}
            {WORDS[state]}
          </output>
        </LogRows>
      </div>
    </div>
  )
}

function emptyText(lines: LogLines, state: Connection['state']) {
  if (lines.total > 0) return 'No line fits.'
  if (state === 'live') return 'Nothing was written yet. New lines appear here.'
  if (state === 'ended') return 'Nothing was written.'
  return ''
}

const number = (count: number) => count.toLocaleString('en')
const plural = (count: number, what: string) => `${number(count)} ${what}${count === 1 ? '' : 's'}`

function countText(lines: LogLines) {
  const all = plural(lines.total, 'line')
  const some = lines.shown.length === lines.total ? all : `${number(lines.shown.length)} of ${all}`
  return [
    lines.paused && `Paused, ${plural(lines.waiting, 'new line')}`,
    some,
    lines.dropped > 0 && `${plural(lines.dropped, 'older line')} dropped here to stay quick`,
  ]
    .filter(Boolean)
    .join(' · ')
}

function download(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain' }))
  const link = document.createElement('a')
  link.href = url
  link.download = `${name}-${new Date().toISOString().slice(0, 19).replaceAll(':', '-')}.txt`
  link.click()
  // The browser reads it a moment later.
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
}

const control =
  'h-9 rounded-md border border-line-strong/80 bg-page transition-colors hover:border-line-strong'

function Choice(props: {
  label: string
  /** The choice for "no filter". */
  all: string
  value: string | null
  options: [value: string, text: string][]
  onChoose: (value: string | null) => void
}) {
  return (
    <div className="relative max-w-48">
      <select
        aria-label={props.label}
        value={props.value === null ? '' : `=${props.value}`}
        onChange={({ target }) =>
          props.onChoose(target.value === '' ? null : target.value.slice(1))
        }
        className={`w-full cursor-pointer appearance-none truncate pr-9 pl-3 font-medium ${control}`}
      >
        <option value="">{props.all}</option>
        {props.options.map(([value, text]) => (
          <option key={value} value={`=${value}`}>
            {text}
          </option>
        ))}
      </select>
      <ChevronDown
        size={16}
        className="pointer-events-none absolute top-1/2 right-3 -translate-y-1/2 text-muted"
      />
    </div>
  )
}
