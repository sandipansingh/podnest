import { useState } from 'react'
import type { UsageHistory } from '../../api/schema'
import { axisOf, isGap, type Kind, KINDS, lineOf, piecesOf, type Point, spanOf } from './usage'

const WIDTH = 1000
const HEIGHT = 200

/** The time, and the day too if the chart is longer than one. */
const clockFor = (length: number) => (at: number) =>
  new Date(at).toLocaleString(undefined, {
    ...(length > 20 * 60 * 60_000 && { day: 'numeric', month: 'short' }),
    hour: '2-digit',
    minute: '2-digit',
  })

/** From when to when the charts go. It stands once, beside the choice of time. */
export function Span({ history }: { history: UsageHistory }) {
  const { start, end } = spanOf(history)
  const clock = clockFor(end - start)
  return (
    <p className="text-muted tabular-nums">
      {clock(start)} to {clock(end)}
    </p>
  )
}

type Props = {
  history: UsageHistory
  kind: Kind
  /** What it may use at most, in the unit of the kind. */
  limit?: number
}

/** One line over time. A person points at it, or uses the arrow keys, to read one step. */
export function Chart({ history, kind, limit }: Props) {
  // A point of the line by its place in it, or a time at which nothing was measured.
  const [at, setAt] = useState<{ index: number } | { gap: number }>()
  const { title, word } = KINDS[kind]
  const points = lineOf(history, kind)
  const last = points.at(-1)
  if (!last) return null
  const { start, end } = spanOf(history)
  const { ticks, top, limit: most } = axisOf(history, kind, limit)
  const clock = clockFor(end - start)
  const x = (time: number) => (time - start) / (end - start)
  const y = (count: number) => 1 - Math.min(1, count / top)
  const highest = points.reduce((a, b) => (b.highest > a.highest ? b : a))
  // The line shows averages, so the highest minute can be above it.
  const perMinute = history.step_ms > 60_000 && (kind === 'cpu' || kind === 'memory')
  const shown = at && 'index' in at ? points[Math.min(at.index, points.length - 1)] : undefined
  const point = (event: React.PointerEvent) => {
    const box = event.currentTarget.getBoundingClientRect()
    const part = Math.min(1, Math.max(0, (event.clientX - box.left) / box.width))
    const wanted = start + part * (end - start)
    const away = (one: Point) => Math.abs(one.at - wanted)
    const nearest = points.reduce((a, b) => (away(b) < away(a) ? b : a))
    // Close to a point on the screen counts too, or a short line is hard to hit.
    const hit = (away(nearest) / (end - start)) * box.width < 6
    setAt(
      !hit && isGap(away(nearest), history.step_ms)
        ? { gap: wanted }
        : { index: points.indexOf(nearest) },
    )
  }
  return (
    <figure className="flex flex-col gap-3">
      <div className="flex gap-3">
        <div
          aria-hidden="true"
          className="relative h-50 shrink-0 text-right text-[13px] leading-0 text-muted tabular-nums"
        >
          {ticks.map(({ count, name }) => (
            <span key={count} className="absolute right-0" style={{ top: `${y(count) * 100}%` }}>
              {name}
            </span>
          ))}
          {/* Makes the column as wide as its longest name. */}
          {ticks.map(({ count, name }) => (
            <span key={count} className="invisible block h-0">
              {name}
            </span>
          ))}
        </div>
        <div className="relative h-50 min-w-0 flex-1">
          <svg
            // Another choice of time is another picture, which fades in.
            key={history.step_ms}
            viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
            preserveAspectRatio="none"
            aria-hidden="true"
            className="absolute inset-0 size-full overflow-visible duration-200 motion-safe:transition-opacity motion-safe:starting:opacity-0"
          >
            {ticks
              .filter(({ count }) => count !== most)
              .map(({ count }) => (
                <Line key={count} y={y(count)} className="stroke-line" />
              ))}
            {most !== undefined && (
              <Line y={y(most)} strokeDasharray="4 4" className="stroke-muted" />
            )}
            {piecesOf(points, history.step_ms).map((piece) => (
              <Piece
                key={piece[0]?.at}
                spots={piece.map((one) => [x(one.at) * WIDTH, y(one.count) * HEIGHT] as const)}
              />
            ))}
          </svg>
          {shown && (
            <Mark x={x(shown.at)} y={y(shown.count)}>
              <span className="font-semibold">{word(shown.count)}</span>{' '}
              <span className="text-muted">{clock(shown.at)}</span>
            </Mark>
          )}
          {at && 'gap' in at && (
            <Mark x={x(at.gap)}>
              <span className="font-semibold">Not measured</span>{' '}
              <span className="text-muted">{clock(at.gap)}</span>
            </Mark>
          )}
          <input
            type="range"
            aria-label={`${title} over time`}
            aria-valuetext={`${word((shown ?? last).count)} at ${clock((shown ?? last).at)}`}
            min={0}
            max={points.length - 1}
            value={shown ? points.indexOf(shown) : points.length - 1}
            className="absolute inset-0 size-full cursor-crosshair touch-pan-y opacity-0"
            // The mouse would move it by number, and the chart is by time: see `point`.
            onMouseDown={(event) => event.preventDefault()}
            onChange={(event) => setAt({ index: Number(event.target.value) })}
            onFocus={(event) => setAt({ index: Number(event.target.value) })}
            onBlur={() => setAt(undefined)}
            onPointerDown={point}
            onPointerMove={point}
            // After a tap it stays, so that a person can read it.
            onPointerLeave={(event) => event.pointerType === 'mouse' && setAt(undefined)}
          />
        </div>
      </div>
      <figcaption className="text-muted">
        {perMinute ? 'Busiest minute' : 'Highest'}:{' '}
        <span className="text-text">{word(highest.highest)}</span> at {clock(highest.at)}
      </figcaption>
    </figure>
  )
}

function Line({ y, ...more }: { y: number } & Omit<React.SVGProps<SVGLineElement>, 'y'>) {
  return (
    <line x2={WIDTH} y1={y * HEIGHT} y2={y * HEIGHT} vectorEffect="non-scaling-stroke" {...more} />
  )
}

function Piece({ spots }: { spots: (readonly [number, number])[] }) {
  const [first, last] = [spots[0], spots.at(-1)]
  if (!first || !last) return null
  const line = spots.map((spot) => spot.join(',')).join(' L')
  return (
    <g>
      <path
        d={`M${first[0]},${HEIGHT} L${line} L${last[0]},${HEIGHT} Z`}
        className="fill-text/10"
      />
      <path
        // A single step is drawn as a dot, by the round end of its line.
        d={`M${line} L${last.join(',')}`}
        fill="none"
        strokeWidth={spots.length === 1 ? 6 : 2}
        strokeLinecap="round"
        strokeLinejoin="round"
        vectorEffect="non-scaling-stroke"
        className="stroke-text"
      />
    </g>
  )
}

/** Where a person points. Without `y` there is nothing to mark on the line. */
function Mark({ x, y, children }: { x: number; y?: number; children: React.ReactNode }) {
  return (
    <div aria-hidden="true" className="pointer-events-none absolute inset-0">
      <span className="absolute inset-y-0 w-px bg-line-strong" style={{ left: `${x * 100}%` }} />
      {y !== undefined && (
        <span
          className="absolute size-2.5 -translate-1/2 rounded-full bg-text ring-2 ring-panel"
          style={{ left: `${x * 100}%`, top: `${y * 100}%` }}
        />
      )}
      <span
        className={`absolute top-1 rounded-md border border-line-strong bg-raised px-2.5 py-1 whitespace-nowrap shadow-over ${x > 0.5 ? '-translate-x-[calc(100%+0.75rem)]' : 'translate-x-3'}`}
        style={{ left: `${x * 100}%` }}
      >
        {children}
      </span>
    </div>
  )
}
