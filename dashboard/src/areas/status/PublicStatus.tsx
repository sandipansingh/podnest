import { useParams } from '@tanstack/react-router'
import { CircleCheck, CircleDashed, CircleX, type LucideIcon, Wrench } from 'lucide-react'
import { type CSSProperties, type PointerEvent, useState } from 'react'
import { api, codeOf } from '../../api/client'
import type { PublicApp, PublicNote, PublicStatus as Shown } from '../../api/schema'
import { Load } from '../../ui'
import { useBranding, useTitle } from '../../ui/branding'
import { useNow } from '../../ui/now'
import { type Look, Status } from '../../ui/Status'
import { when } from '../teams/when'
import { barOf, dayName, headline, nowWords, percent, podsInRow } from './words'
import './status.css'

const icons: Record<Look, LucideIcon> = {
  live: CircleCheck,
  building: Wrench,
  failed: CircleX,
  asleep: CircleDashed,
}
const words: Record<Look, string> = {
  live: 'text-live',
  building: 'text-building',
  failed: 'text-failed',
  asleep: 'text-asleep',
}
const grounds: Record<Look, string> = {
  live: 'bg-live',
  building: 'bg-building',
  failed: 'bg-failed',
  asleep: 'bg-asleep',
}

export default function PublicStatus() {
  const { pageId = '' } = useParams({ strict: false })
  const status = api.useQuery(
    'get',
    '/status/{id}',
    { params: { path: { id: pageId } } },
    {
      enabled: pageId !== '',
      refetchInterval: (query) => (codeOf(query.state.error) === 'not_found' ? false : 30_000),
    },
  )
  const gone = pageId === '' || codeOf(status.error) === 'not_found'
  const { name: brand } = useBranding()
  return (
    <div className="flex min-h-dvh flex-col">
      <main className="mx-auto flex w-full max-w-5xl flex-1 flex-col gap-10 px-4 py-10 sm:px-6 sm:py-14">
        {/* A page that was switched off must not stay on somebody's screen. */}
        {gone ? (
          <Nothing />
        ) : (
          <Load query={status}>
            {(shown) => <Page status={shown} lost={status.failureCount > 0} />}
          </Load>
        )}
      </main>
      <footer className="mx-auto flex w-full max-w-5xl flex-wrap justify-between gap-x-6 gap-y-1 px-4 pb-8 text-[13px] text-muted sm:px-6">
        {!gone && <p>Written by the team that runs these apps</p>}
        {brand === 'Podnest' && (
          <p>
            Made with{' '}
            <a href="https://podnest.dev" className="transition-colors hover:text-text">
              Podnest
            </a>
          </p>
        )}
      </footer>
    </div>
  )
}

function Nothing() {
  useTitle('No status page')
  return (
    <div className="m-auto max-w-sm text-center">
      <h1 className="text-xl font-semibold">There is no status page here</h1>
      <p className="mt-2 text-muted">The address may be wrong, or the page is switched off.</p>
    </div>
  )
}

function Page({ status, lost }: { status: Shown; lost: boolean }) {
  useTitle(status.name)
  const goesOn = (note: PublicNote) => note.kind !== 'info' && !note.over_at
  const open = status.notes.filter(goesOn)
  const others = status.notes.filter((note) => !goesOn(note))
  return (
    <>
      <header>
        <h1 className="text-2xl font-semibold tracking-tight wrap-anywhere sm:text-[28px]">
          {status.name}
        </h1>
        {status.about && (
          <p className="mt-2 max-w-2xl whitespace-pre-line text-muted wrap-anywhere">
            {status.about}
          </p>
        )}
      </header>
      <div className="flex flex-col gap-3">
        <Now status={status} lost={lost} />
        {open.map((note) => (
          <Note key={`${note.at} ${note.title}`} note={note} />
        ))}
      </div>
      {status.apps.length > 0 && (
        <section aria-labelledby="parts" className="flex flex-col gap-4">
          <div className="flex flex-wrap items-baseline justify-between gap-x-4">
            <h2 id="parts" className="text-base font-semibold">
              The last 30 days
            </h2>
            <p className="text-[13px] text-muted">Days are in UTC</p>
          </div>
          <ul className="grid gap-4 md:grid-cols-2">
            {status.apps.map((app, at) => (
              // Two may have the same name, and the order only changes when the team changes it.
              <Tile key={`${at} ${app.name}`} app={app} />
            ))}
          </ul>
        </section>
      )}
      {others.length > 0 && (
        <section aria-labelledby="notes" className="flex flex-col gap-4">
          <h2 id="notes" className="text-base font-semibold">
            Notes
          </h2>
          <ul className="divide-y divide-line rounded-lg border border-line bg-panel">
            {others.map((note) => (
              <li key={`${note.at} ${note.title}`} className="px-5 py-4">
                <NoteText note={note} />
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  )
}

/** The answer to why people come here: one sentence, and a pod with a light for each app. */
function Now({ status, lost }: { status: Shown; lost: boolean }) {
  const now = useNow(10_000)
  const { look, text } = lost
    ? { look: 'asleep' as const, text: 'No new numbers' }
    : headline(status)
  // Without any check, "Checked" would not be true.
  const checked = status.apps.some((app) => app.state === 'up' || app.state === 'down')
  const Icon = icons[look]
  return (
    <section
      aria-label="Right now"
      className="relative overflow-hidden rounded-lg border border-line bg-panel bg-dots shadow-card"
    >
      <div className="flex flex-wrap items-center justify-between gap-x-10 gap-y-6 bg-linear-to-r from-panel from-35% to-transparent px-6 py-8 sm:px-8 sm:py-10">
        <div className="flex min-w-0 items-start gap-4">
          <Icon size={28} aria-hidden="true" className={`mt-0.5 shrink-0 ${words[look]}`} />
          <div className="min-w-0">
            <output className="block text-2xl leading-8 font-semibold tracking-tight wrap-anywhere">
              {text}
            </output>
            <p className="mt-1 text-muted">
              {lost
                ? 'This page cannot be reached. Last numbers from '
                : `${checked ? 'Checked' : 'Updated'} `}
              <time dateTime={new Date(status.at).toISOString()}>{when(status.at, now)}</time>
            </p>
          </div>
        </div>
        <div
          aria-hidden="true"
          className="grid gap-1.5"
          style={{ gridTemplateColumns: `repeat(${podsInRow(status.apps.length)}, 2.25rem)` }}
        >
          {status.apps.map((app, at) => (
            <span
              key={`${at} ${app.name}`}
              title={app.name}
              style={{ '--at': at } as CSSProperties}
              className="status-pod grid size-9 place-items-center rounded-sm border border-line-strong/60 bg-raised shadow-card"
            >
              <span
                className={`h-1 w-4 rounded-full ${lost ? 'bg-asleep/40' : grounds[nowWords[app.state].look]} ${!lost && app.state === 'down' ? 'status-down' : ''}`}
              />
            </span>
          ))}
        </div>
      </div>
    </section>
  )
}

function Tile({ app }: { app: PublicApp }) {
  const now = useNow(60_000)
  const [chosen, choose] = useState<number>()
  const { look, word } = nowWords[app.state]
  const last = app.days.length - 1
  const bars = app.days.map((day, at) => ({
    ...barOf(day, now, at === last && app.state === 'down'),
    day: dayName(day.at),
  }))
  const bar = chosen === undefined ? undefined : bars[chosen]
  const read = bar ?? bars[last]
  // A finger that slides over the bars reads one after the other, like a mouse.
  const point = (event: PointerEvent<HTMLDivElement>) => {
    const { left, width } = event.currentTarget.getBoundingClientRect()
    const at = Math.floor(((event.clientX - left) / width) * bars.length)
    choose(Math.max(0, Math.min(bars.length - 1, at)))
  }
  const told = bars.filter((one) => one.look !== 'live' || one.measured < 1)
  return (
    <li className="flex min-w-0 flex-col gap-4 rounded-lg border border-line bg-raised p-5 shadow-card transition-colors hover:border-line-strong">
      <div className="flex items-start justify-between gap-4">
        <h3 className="min-w-0 text-base font-semibold wrap-anywhere">{app.name}</h3>
        <Status look={look}>{word}</Status>
      </div>
      <div
        className="relative flex h-10 touch-pan-y gap-[3px] rounded-[3px] outline-offset-4 has-focus-visible:outline-2 has-focus-visible:outline-text"
        onPointerDown={point}
        onPointerMove={point}
        // After a tap the day stays, or nobody could read it.
        onPointerLeave={(event) => event.pointerType === 'mouse' && choose(undefined)}
      >
        {/* For the keyboard and screen readers. Nobody sees it. */}
        <input
          type="range"
          aria-label={`Days of ${app.name}`}
          aria-valuetext={read && `${read.day}: ${read.text}`}
          min={0}
          max={last}
          value={chosen ?? last}
          onChange={(event) => choose(event.currentTarget.valueAsNumber)}
          onFocus={() => choose((at) => at ?? last)}
          onBlur={() => choose(undefined)}
          className="pointer-events-none absolute inset-0 opacity-0"
        />
        {bars.map((one, at) => (
          <span
            key={app.days[at]!.at}
            className={`flex min-w-0 flex-1 flex-col justify-end overflow-hidden rounded-[3px] transition-colors ${chosen === at ? 'bg-line-strong' : 'bg-line'}`}
          >
            <span
              style={
                {
                  height: `${one.measured === 0 ? 0 : Math.max(15, one.measured * 100)}%`,
                  '--at': at,
                } as CSSProperties
              }
              className={`status-bar origin-bottom transition-colors ${chosen !== at && one.look === 'live' ? 'bg-live/50' : grounds[one.look]} ${chosen === at ? 'brightness-125' : ''}`}
            />
          </span>
        ))}
      </div>
      <p aria-hidden="true" className="flex justify-between gap-3 text-[13px] text-muted">
        {bar ? (
          <>
            <span className="shrink-0 text-text">{bar.day}</span>
            <span className="truncate">{bar.text}</span>
          </>
        ) : (
          <>
            <span>30 days ago</span>
            <span className="text-text tabular-nums">{percent(app.uptime)}</span>
            <span>Today</span>
          </>
        )}
      </p>
      <div className="sr-only">
        <p>{percent(app.uptime)} in the last 30 days.</p>
        {told.length === bars.length && told.every((one) => one.measured === 0) ? (
          <p>No day was measured.</p>
        ) : told.length > 0 ? (
          <ul>
            {told.map((one) => (
              <li key={one.day}>
                {one.day}: {one.text}
              </li>
            ))}
          </ul>
        ) : (
          <p>No problems on any day.</p>
        )}
      </div>
    </li>
  )
}

/** One that goes on. */
function Note({ note }: { note: PublicNote }) {
  return (
    <article className="rounded-lg border border-building/30 bg-building-bg/40 px-5 py-4">
      <NoteText note={note} />
    </article>
  )
}

/** React writes both texts as text, so nothing in them can become HTML or a link. */
function NoteText({ note }: { note: PublicNote }) {
  const full = (at: number) =>
    new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
  const over = note.over_at
  return (
    <>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <h3 className="font-semibold wrap-anywhere">{note.title}</h3>
        {note.kind !== 'info' &&
          (over ? (
            <Status look="live" quiet>
              {note.kind === 'problem' ? 'Solved' : 'Done'}
            </Status>
          ) : (
            <Status look="building" quiet>
              {note.kind === 'problem' ? 'We are on it' : 'Planned work'}
            </Status>
          ))}
      </div>
      <p className="mt-0.5 text-[13px] text-muted">
        <time dateTime={new Date(note.at).toISOString()}>{full(note.at)}</time>
        {over && (
          <>
            {' '}
            until <time dateTime={new Date(over).toISOString()}>{full(over)}</time>
          </>
        )}
      </p>
      {note.text && <p className="mt-2 max-w-3xl whitespace-pre-line wrap-anywhere">{note.text}</p>}
    </>
  )
}
