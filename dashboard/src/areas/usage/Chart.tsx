import { useState } from 'react'
import type { UsageHistory } from '../../api/schema'
import { type Kind, KINDS, lineOf, piecesOf, type Point } from './usage'

const WIDTH = 1000
const HEIGHT = 200
const LINES = [0, 0.25, 0.5, 0.75, 1]

/** The time, and the day too if the chart is longer than one. */
const clockFor = (days: boolean) => (at: number) =>
  new Date(at).toLocaleString(undefined, {
    ...(days && { day: 'numeric', month: 'short' }),
    hour: '2-digit',
    minute: '2-digit',
  })

/** One line over time. A person points at it, or uses the arrow keys, to read one step. */
export function Chart({ history, kind }: { history: UsageHistory; kind: Kind }) {
  const [at, setAt] = useState<number>()
  const { title, word } = KINDS[kind]
  const { points, top } = lineOf(history, kind)
  const [first, last] = [points[0], points.at(-1)]
  if (!first || !last) return null
  const clock = clockFor(last.at - first.at > 20 * 60 * 60_000)
  const length = Math.max(1, last.at - first.at)
  const x = (point: Point) => ((point.at - first.at) / length) * WIDTH
  const y = (point: Point) => HEIGHT - Math.min(1, point.count / top) * HEIGHT
  const highest = points.reduce((a, b) => (b.highest > a.highest ? b : a))
  // The line shows averages, so the highest minute can be above it.
  const perMinute = history.step_ms > 60_000 && (kind === 'cpu' || kind === 'memory')
  const shown = at === undefined ? undefined : points[Math.min(at, points.length - 1)]
  const near = (part: number) => {
    const wanted = first.at + part * length
    return points.reduce(
      (best, point, index) =>
        Math.abs(point.at - wanted) < Math.abs((points[best]?.at ?? 0) - wanted) ? index : best,
      0,
    )
  }
  return (
    <figure className="flex flex-col gap-3">
      <div className="flex gap-3">
        <div
          aria-hidden="true"
          className="flex h-50 shrink-0 flex-col-reverse justify-between text-right text-[13px] leading-0 text-muted tabular-nums"
        >
          {LINES.map((part) => (
            <span key={part} className={part % 0.5 === 0 ? '' : 'invisible'}>
              {word(top * part)}
            </span>
          ))}
        </div>
        <div className="relative h-50 min-w-0 flex-1">
          <svg
            viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
            preserveAspectRatio="none"
            aria-hidden="true"
            className="absolute inset-0 size-full overflow-visible"
          >
            {LINES.map((part) => (
              <line
                key={part}
                x2={WIDTH}
                y1={HEIGHT * part}
                y2={HEIGHT * part}
                vectorEffect="non-scaling-stroke"
                className="stroke-line"
              />
            ))}
            {piecesOf(points, history.step_ms).map((piece) => {
              const line = piece.map((point) => `${x(point)},${y(point)}`).join(' L')
              const [start, end] = [piece[0], piece.at(-1)]
              return (
                start &&
                end && (
                  <g key={start.at}>
                    <path
                      d={`M${x(start)},${HEIGHT} L${line} L${x(end)},${HEIGHT} Z`}
                      className="fill-text/10"
                    />
                    <path
                      // A single step is drawn as a dot, by the round end of its line.
                      d={`M${line} L${x(end)},${y(end)}`}
                      fill="none"
                      strokeWidth={2}
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      vectorEffect="non-scaling-stroke"
                      className="stroke-text"
                    />
                  </g>
                )
              )
            })}
          </svg>
          {shown && (
            <Mark
              x={x(shown) / WIDTH}
              y={y(shown) / HEIGHT}
              point={shown}
              word={word}
              clock={clock}
            />
          )}
          <input
            type="range"
            aria-label={`${title} over time`}
            aria-valuetext={`${word((shown ?? last).count)} at ${clock((shown ?? last).at)}`}
            min={0}
            max={points.length - 1}
            value={at ?? points.length - 1}
            className="absolute inset-0 size-full cursor-crosshair opacity-0"
            onChange={(event) => setAt(Number(event.target.value))}
            onFocus={(event) => setAt(Number(event.target.value))}
            onBlur={() => setAt(undefined)}
            onPointerMove={(event) => {
              const box = event.currentTarget.getBoundingClientRect()
              setAt(near((event.clientX - box.left) / box.width))
            }}
            onPointerLeave={() => setAt(undefined)}
          />
        </div>
      </div>
      <figcaption className="flex flex-wrap justify-between gap-x-6 gap-y-1 text-muted">
        <span>
          {clock(first.at)} to {clock(last.at)}
        </span>
        <span>
          {perMinute ? 'Busiest minute' : 'Highest'}:{' '}
          <span className="text-text">{word(highest.highest)}</span> at {clock(highest.at)}
        </span>
      </figcaption>
    </figure>
  )
}

type MarkProps = {
  x: number
  y: number
  point: Point
  word: (count: number) => string
  clock: (at: number) => string
}

function Mark({ x, y, point, word, clock }: MarkProps) {
  return (
    <div aria-hidden="true" className="pointer-events-none absolute inset-0">
      <span className="absolute inset-y-0 w-px bg-line-strong" style={{ left: `${x * 100}%` }} />
      <span
        className="absolute size-2.5 -translate-1/2 rounded-full bg-text ring-2 ring-panel"
        style={{ left: `${x * 100}%`, top: `${y * 100}%` }}
      />
      <span
        className={`absolute top-1 rounded-md border border-line-strong bg-raised px-2.5 py-1 whitespace-nowrap shadow-over ${x > 0.5 ? '-translate-x-[calc(100%+0.75rem)]' : 'translate-x-3'}`}
        style={{ left: `${x * 100}%` }}
      >
        <span className="font-semibold">{word(point.count)}</span>{' '}
        <span className="text-muted">{clock(point.at)}</span>
      </span>
    </div>
  )
}
