import { useQueryClient } from '@tanstack/react-query'
import { Download, Pause, Play, Search } from 'lucide-react'
import { type ReactNode, useEffect, useReducer, useRef, useState } from 'react'
import { client, codeOf } from '../../api/client'
import type { Stream } from '../../api/schema'
import { Button, Planned, Problem } from '../../ui'
import { Choice, control } from './Choice'
import { forFile } from './clean'
import { download } from './download'
import { type Connection, follow, type Open } from './follow'
import { type Filter, LogLines } from './lines'
import { LogRows } from './LogRows'
import { FIRST, moreThan, startText } from './start'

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
  /** How many copies of an app run. Each has its own log. */
  copies?: number
  /** See `LogRows`. */
  hidesErr?: boolean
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
  return <Copies key={JSON.stringify(props.of)} {...props} />
}

function Copies({ copies = 1, ...props }: Props) {
  const [chosen, choose] = useState(1)
  // It may be gone, because the app is quiet now.
  const copy = chosen > copies ? 1 : chosen
  const choice = copies > 1 && (
    <Choice
      label="Copy"
      all="Copy 1"
      value={copy === 1 ? null : `${copy}`}
      options={Array.from({ length: copies - 1 }, (_, at) => [`${at + 2}`, `Copy ${at + 2}`])}
      onChoose={(value) => choose(Number(value ?? 1))}
    />
  )
  const name = copy === 1 ? props.name : `${props.name}-copy-${copy}`
  return <View key={copy} {...props} name={name} copy={copy} choice={choice} />
}

type ViewProps = Omit<Props, 'copies'> & { copy: number; choice: ReactNode }

const opener =
  (of: Props['of'], copy: number, asked: number): Open =>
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
            params: {
              path: { id: of.service },
              query: {
                service: of.part,
                ...(copy > 1 && { copy }),
                ...(asked > FIRST && { lines: asked }),
              },
            },
          })
        : await client.GET('/deploys/{id}/logs', {
            ...options,
            params: { path: { id: of.deploy } },
          })
    if (!data) throw new Error('The answer is empty.')
    return data
  }

/** Reads the log as long as it is on screen. */
function useLog(of: Props['of'], copy: number) {
  const queries = useQueryClient()
  const [lines] = useState(() => new LogLines())
  const [asked, setAsked] = useState(FIRST)
  const [open, setOpen] = useState(() => opener(of, copy, FIRST))
  /** The lines here stay until the same log comes from further back. */
  const replaces = useRef(false)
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
      add: (some) => {
        if (replaces.current) lines.restart()
        replaces.current = false
        lines.add(some)
      },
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

  const read = (count: number) => {
    setAsked(count)
    setOpen(() => opener(of, copy, count))
  }
  return {
    lines,
    connection,
    asked,
    tryAgain: () => read(asked),
    loadOlder: (count: number) => {
      replaces.current = true
      read(count)
    },
    draw,
  }
}

function View({ of, name, fill, copy, choice, hidesErr }: ViewProps) {
  const { lines, connection, asked, tryAgain, loadOlder, draw } = useLog(of, copy)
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

  // A build log is always here from its start.
  const start = 'service' in of ? startText(lines, filter, asked) : undefined
  const more = moreThan(asked)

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
          {choice}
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
        {start && (
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-line px-4 py-2 text-muted">
            <p>{start} Podnest can keep them: see Older logs.</p>
            {more && (
              <Button
                look="plain"
                className="h-9"
                disabled={state !== 'live'}
                onClick={() => {
                  loadOlder(more)
                  // Another filter object, so that the view starts at the newest line again.
                  change({})
                }}
              >
                Load older lines
              </Button>
            )}
          </div>
        )}
        <LogRows
          lines={lines}
          filter={filter}
          empty={emptyText(lines, state)}
          marksErrors={'service' in of}
          hidesErr={hidesErr}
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
