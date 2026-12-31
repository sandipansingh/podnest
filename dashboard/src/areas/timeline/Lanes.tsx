import type { Timeline, TimelineItem, UsageHistory } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { axisOf, KINDS, lineOf, piecesOf } from '../usage/usage'
import { type Kind, kindOf, lookOf, rowOf, titleOf } from './timeline'

type Props = {
  timeline: Timeline
  usage?: UsageHistory
  chosen: string | undefined
  choose: (id: string | undefined) => void
}

const LANES: { kind: Kind; title: string }[] = [
  { kind: 'deploy', title: 'Deploys' },
  { kind: 'change', title: 'Changes' },
  { kind: 'alert', title: 'Alerts' },
]

/** How far along a time is, from 0 to 100. */
const along = ({ from, to }: Timeline, at: number) =>
  Math.min(100, Math.max(0, ((at - from) / (to - from)) * 100))

/**
 * Everything on one line of time. It is a picture of the list below, which says the same in words,
 * so screen readers and the keyboard use only the list.
 */
export function Lanes({ timeline, usage, chosen, choose }: Props) {
  const item = timeline.items.find(({ id }) => id === chosen)
  const shown = LANES.filter(
    ({ kind }) => (kind !== 'deploy' || timeline.deploys) && (kind !== 'alert' || timeline.alerts),
  )
  return (
    <div
      aria-hidden="true"
      className="grid grid-cols-[4.5rem_minmax(0,1fr)] rounded-lg border border-line bg-panel px-5 py-4 max-md:px-4"
    >
      <div className="col-start-1 row-start-1 flex flex-col text-[13px] text-muted">
        {usage && usage.items.length > 0 && (
          <>
            <span className="flex h-16 items-center">{KINDS.cpu.title}</span>
            <span className="flex h-16 items-center">{KINDS.memory.title}</span>
          </>
        )}
        {shown.map(({ kind, title }) => (
          <span key={kind} className="flex h-10 items-center">
            {title}
          </span>
        ))}
      </div>
      <div className="relative col-start-2 row-start-1">
        {usage && usage.items.length > 0 && (
          <>
            <Line timeline={timeline} usage={usage} kind="cpu" />
            <Line timeline={timeline} usage={usage} kind="memory" />
          </>
        )}
        {shown.map(({ kind }) => (
          <div key={kind} className="relative h-10 border-t border-line">
            {timeline.items
              .filter((one) => kindOf(one) === kind)
              .map((one) => (
                <Mark
                  key={one.id}
                  item={one}
                  timeline={timeline}
                  chosen={one.id === chosen}
                  choose={choose}
                />
              ))}
          </div>
        ))}
        {item && (
          <span
            className="pointer-events-none absolute inset-y-0 w-px bg-muted"
            style={{ left: `${along(timeline, item.at)}%` }}
          />
        )}
      </div>
      <Times timeline={timeline} />
    </div>
  )
}

function Line(props: { timeline: Timeline; usage: UsageHistory; kind: 'cpu' | 'memory' }) {
  const { timeline, usage, kind } = props
  const { top } = axisOf(usage, kind)
  const pieces = piecesOf(lineOf(usage, kind), usage.step_ms)
  const spots = (piece: (typeof pieces)[number]) =>
    piece.map(({ at, count }) => [along(timeline, at), 100 - Math.min(1, count / top) * 90])
  return (
    <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="block h-16 w-full py-2">
      {pieces.map((piece) => {
        const line = spots(piece)
          .map((spot) => spot.join(','))
          .join(' L')
        const [first, last] = [spots(piece)[0]!, spots(piece).at(-1)!]
        return (
          <g key={piece[0]!.at}>
            <path d={`M${first[0]},100 L${line} L${last[0]},100 Z`} className="fill-text/10" />
            <path
              d={`M${line} L${last.join(',')}`}
              fill="none"
              strokeWidth={1.5}
              strokeLinecap="round"
              strokeLinejoin="round"
              vectorEffect="non-scaling-stroke"
              className="stroke-text"
            />
          </g>
        )
      })}
    </svg>
  )
}

const COLORS: Record<Look, string> = {
  live: 'bg-live',
  building: 'bg-building',
  failed: 'bg-failed',
  asleep: 'bg-muted',
}

type MarkProps = { item: TimelineItem; timeline: Timeline; chosen: boolean } & Pick<Props, 'choose'>

function Mark({ item, timeline, chosen, choose }: MarkProps) {
  const { alert, change } = item
  const start = along(timeline, item.at)
  const width = alert ? along(timeline, alert.closed_at ?? timeline.to) - start : 0
  // An alert that is over was still trouble at that time.
  const color = alert ? 'bg-failed' : change ? 'bg-text' : COLORS[lookOf(item)]
  return (
    <button
      type="button"
      tabIndex={-1}
      aria-label={titleOf(item)}
      title={titleOf(item)}
      // Bigger than what is drawn, so that a finger hits it too.
      className="absolute top-1/2 flex h-8 min-w-4 -translate-y-1/2 cursor-pointer items-center"
      style={{ left: `calc(${start}% - 0.5rem)`, width: `calc(${width}% + 1rem)` }}
      onPointerEnter={(event) => event.pointerType === 'mouse' && choose(item.id)}
      onPointerLeave={(event) => event.pointerType === 'mouse' && choose(undefined)}
      onClick={() => {
        choose(item.id)
        const calm = window.matchMedia('(prefers-reduced-motion: reduce)').matches
        document
          .getElementById(rowOf(item.id))
          ?.scrollIntoView({ block: 'center', behavior: calm ? 'auto' : 'smooth' })
      }}
    >
      <span
        className={`mx-1 h-2 w-full rounded-full ring-panel motion-safe:transition-transform ${color} ${chosen ? 'scale-y-150 ring-2' : ''}`}
      />
    </button>
  )
}

function Times({ timeline }: { timeline: Timeline }) {
  const { from, to } = timeline
  const long = to - from > 30 * 60 * 60_000
  const word = (at: number) =>
    new Date(at).toLocaleString(
      undefined,
      long ? { day: 'numeric', month: 'short' } : { hour: '2-digit', minute: '2-digit' },
    )
  return (
    <div className="col-start-2 flex justify-between border-t border-line pt-2 text-[13px] text-muted tabular-nums">
      {[0, 1, 2, 3, 4].map((at) => (
        <span key={at} className={at % 2 === 1 ? 'max-md:hidden' : ''}>
          {at === 4 ? 'Now' : word(from + ((to - from) * at) / 4)}
        </span>
      ))}
    </div>
  )
}
