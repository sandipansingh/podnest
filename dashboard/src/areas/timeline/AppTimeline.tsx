import { keepPreviousData } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Bell, ChevronRight, type LucideIcon, Rocket, SlidersHorizontal } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service, Timeline, TimelineItem } from '../../api/schema'
import { Empty, Load } from '../../ui'
import { StateIcon } from '../../ui/State'
import { Exact } from '../history/Changes'
import { useServiceHistory } from '../usage/data'
import { PickTime } from '../usage/parts'
import type { Hours } from '../usage/usage'
import { Lanes } from './Lanes'
import { afterWhat, byDay, detailOf, type Kind, kindOf, lookOf, rowOf, titleOf } from './timeline'

type Props = { app: Service; project: Project }

/** Deploys, changes, alerts and usage under each other, to see what broke an app. */
export default function AppTimeline({ app, project }: Props) {
  const [hours, setHours] = useState<Hours>(24)
  const [chosen, choose] = useState<string>()
  const can = useCan()
  const timeline = api.useQuery(
    'get',
    '/services/{id}/timeline',
    { params: { path: { id: app.id }, query: { hours } } },
    { refetchInterval: 30_000, placeholderData: keepPreviousData },
  )
  const place = { ...app, team_id: project.team_id }
  const graph = { choose, chosen }
  return (
    <Load query={timeline}>
      {(found) => (
        <div className="flex flex-col gap-6">
          <div className="flex flex-col gap-4">
            <PickTime hours={hours} choose={setHours} />
            {can('usage.read', place) ? (
              <WithUsage id={app.id} hours={hours} timeline={found} {...graph} />
            ) : (
              <Lanes timeline={found} {...graph} />
            )}
            <Missing timeline={found} />
          </div>
          {found.items.length === 0 ? (
            <Empty>Nothing happened in this time. Choose a longer one above.</Empty>
          ) : (
            <Events items={found.items} {...graph} />
          )}
        </div>
      )}
    </Load>
  )
}

type Choice = { chosen: string | undefined; choose: (id: string | undefined) => void }

/** The timeline does not wait for the usage, and is there without it. */
function WithUsage(props: { id: string; hours: Hours; timeline: Timeline } & Choice) {
  const usage = useServiceHistory(props.id, props.hours)
  return <Lanes {...props} usage={usage.data} />
}

/** So that nobody takes a part for all of it. */
function Missing({ timeline }: { timeline: Timeline }) {
  const hidden = [!timeline.deploys && 'deploys', !timeline.alerts && 'alerts'].filter(Boolean)
  const lines = [
    timeline.more && 'So much happened that the oldest is left out. Choose a shorter time.',
    timeline.changes === 'own' && 'Of the changes, you see only your own.',
    hidden.length > 0 && `Your role does not show ${hidden.join(' and ')}.`,
  ].filter(Boolean)
  return lines.length > 0 && <p className="text-muted">{lines.join(' ')}</p>
}

const ICONS: Record<Kind, LucideIcon> = { deploy: Rocket, change: SlidersHorizontal, alert: Bell }

function Events({ items, chosen, choose }: { items: TimelineItem[] } & Choice) {
  return (
    <div className="flex flex-col gap-6">
      {byDay(items).map(({ day, items: ofDay }) => (
        <section key={day} aria-label={day} className="flex flex-col gap-3">
          <h2 className="text-[13px] font-semibold text-muted">{day}</h2>
          <ul className="contain-inline-size divide-y divide-line overflow-hidden rounded-lg border border-line bg-panel">
            {ofDay.map((item) => (
              <Event
                key={item.id}
                item={item}
                after={afterWhat(item, items)}
                chosen={item.id === chosen}
                choose={choose}
              />
            ))}
          </ul>
        </section>
      ))}
    </div>
  )
}

type EventProps = {
  item: TimelineItem
  after: string | undefined
  chosen: boolean
  choose: Choice['choose']
}

function Event({ item, after, chosen, choose }: EventProps) {
  const kind = kindOf(item)
  const Icon = ICONS[kind]
  const look = lookOf(item)
  const detail = detailOf(item)
  const { deploy, change } = item
  const who = change && (change.actor_name ?? 'Someone who is gone')
  const failed = deploy?.state === 'failed'
  const at = new Date(item.at)
  return (
    <li
      id={rowOf(item.id)}
      className={`group relative flex items-center gap-4 px-5 py-3 transition-colors max-md:gap-3 max-md:px-4 ${chosen ? 'bg-selected' : ''}`}
      onPointerEnter={(event) => event.pointerType === 'mouse' && choose(item.id)}
      onPointerLeave={(event) => event.pointerType === 'mouse' && choose(undefined)}
    >
      <time
        dateTime={at.toISOString()}
        title={at.toLocaleString()}
        className="w-16 shrink-0 text-muted tabular-nums max-md:w-auto"
      >
        {at.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })}
      </time>
      <span className="flex size-8 shrink-0 items-center justify-center rounded-md border border-line bg-raised text-muted">
        {look === 'asleep' ? <Icon size={16} /> : <StateIcon look={look} />}
      </span>
      <div className="min-w-0 flex-1 leading-snug">
        <p className={`font-medium wrap-anywhere ${failed ? 'text-failed' : ''}`}>
          {titleOf(item)}
        </p>
        {(detail || after) && (
          <p className="text-[13px] wrap-anywhere text-muted">
            {detail && <Exact text={detail} />}
            {detail && after && ' · '}
            {after && <span className="text-text">{after}</span>}
          </p>
        )}
        {who && (
          <p className="text-[13px] wrap-anywhere text-muted md:hidden">
            <Exact text={who} />
          </p>
        )}
      </div>
      {who && (
        <span className="max-w-48 truncate text-muted max-md:hidden">
          <Exact text={who} />
        </span>
      )}
      {deploy && (
        <Link
          to="/deploys/$deployId"
          params={{ deployId: deploy.id }}
          aria-label={`Open deploy ${deploy.number}`}
          className="p-2 text-muted after:absolute after:inset-0"
          onFocus={() => choose(item.id)}
          onBlur={() => choose(undefined)}
        >
          <ChevronRight
            size={16}
            className="motion-safe:transition-transform motion-safe:group-hover:translate-x-0.5"
          />
        </Link>
      )}
    </li>
  )
}
