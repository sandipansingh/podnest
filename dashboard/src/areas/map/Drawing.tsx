import { Maximize, Minus, Plus } from 'lucide-react'
import { type PointerEvent, useCallback, useId, useMemo, useRef, useState } from 'react'
import { useNow } from '../../ui/now'
import { AppTile } from '../notes/AppTile'
import { ago } from '../deploys/words'
import type { Item } from './facts'
import { layout } from './layout'
import { ItemLink } from './links'
import { StateLine } from '../../ui/State'
import { lineOf, markOf, type More, stateOf } from './more'

const PADDING = 40
/** The buttons on the left and the activity on the right stand over the ground. */
const LEFT = 72
const RIGHT = 280
const clamp = (zoom: number) => Math.min(1.5, Math.max(0.3, zoom))

type DrawingProps = {
  name: string
  items: Item[]
  /** The one whose panel is open. */
  open?: string
  more: (id: string) => More
}

/** The items of one environment as cards on a wide ground, with lines from left to right. */
export function Drawing({ name, items, open, more }: DrawingProps) {
  const { boxes, lines, size, width, height } = useMemo(() => layout(items), [items])
  // Fits the width until somebody zooms. A tall map scrolls, or its words would become too small.
  const [chosen, setChosen] = useState<number>()
  const [room, setRoom] = useState(0)
  const [pointed, setPointed] = useState<string>()
  const [line, setLine] = useState<string>()
  const measure = useCallback((element: HTMLDivElement) => {
    const wide = matchMedia('(min-width: 90rem)')
    const watch = new ResizeObserver(() =>
      setRoom(element.clientWidth - LEFT - (wide.matches ? RIGHT : PADDING)),
    )
    watch.observe(element)
    return () => watch.disconnect()
  }, [])
  const zoom = chosen ?? (room > 0 ? clamp(Math.min(1.1, room / width)) : 1)
  const mark = useId()
  const near = pointed ?? open
  // The names of env vars only show for what somebody points at, or they would cover the lines.
  const isNear = ({ key, from, to }: { key: string; from: string; to: string }) =>
    line ? key === line : from === near || to === near
  return (
    <div className="relative h-[max(32rem,calc(100dvh-12.25rem))] overflow-hidden border-b border-line bg-panel max-md:hidden">
      <div
        ref={measure}
        {...useDrag()}
        className="flex size-full cursor-grab py-10 pr-10 pl-18 min-[90rem]:pr-70 overflow-auto bg-dots [scrollbar-width:thin] active:cursor-grabbing"
      >
        <div className="m-auto shrink-0" style={{ width: width * zoom, height: height * zoom }}>
          <div
            className="relative origin-top-left"
            style={{ width, height, transform: `scale(${zoom})` }}
          >
            <svg
              aria-hidden="true"
              width={width}
              height={height}
              className="absolute inset-0 overflow-visible fill-none"
            >
              <marker
                id={mark}
                viewBox="0 0 8 8"
                refX="7"
                refY="4"
                markerWidth="8"
                markerHeight="8"
                orient="auto"
              >
                <path d="M0 .5 8 4 0 7.500Z" className="fill-asleep" />
              </marker>
              {lines.map((each) => {
                const mine = isNear(each)
                return (
                  <path
                    key={each.key}
                    d={each.path}
                    markerEnd={`url(#${mark})`}
                    strokeWidth="1.5"
                    strokeDasharray="4 4"
                    className={`transition-[stroke,opacity] ${mine ? 'stroke-text motion-safe:animate-flow' : near || line ? 'stroke-line-strong opacity-50' : 'stroke-asleep/45'}`}
                  />
                )
              })}
              {/* Wide enough to point at. */}
              {lines.map(({ key, path }) => (
                <path
                  key={key}
                  d={path}
                  strokeWidth="16"
                  className="stroke-transparent [pointer-events:stroke]"
                  onPointerEnter={() => setLine(key)}
                  onPointerLeave={() => setLine(undefined)}
                />
              ))}
            </svg>
            <ul aria-label={`Map of ${name}`}>
              {boxes.map(({ key, item, x, y }) => (
                <li
                  key={key}
                  onPointerEnter={() => setPointed(item.id)}
                  onPointerLeave={() => setPointed(undefined)}
                  className={`absolute flex flex-col justify-between rounded-lg border bg-raised p-4 shadow-card transition-colors ${item.id === open ? 'border-text' : 'border-line-strong/70'} ${item.to ? 'hover:border-muted hover:bg-selected' : ''}`}
                  style={{ left: x, top: y, ...size }}
                >
                  <Words
                    item={item}
                    more={more(item.id)}
                    focus={(on) => setPointed(on ? item.id : undefined)}
                  />
                </li>
              ))}
            </ul>
            {/* The table below says the same in words. */}
            <div aria-hidden="true">
              {lines.filter(isNear).map(({ key, envVars, middle: [left, top] }) => (
                <span
                  key={key}
                  className="pointer-events-none absolute flex max-w-44 gap-1 rounded-sm border border-line-strong bg-selected px-1.5 py-0.5 font-mono text-[10.5px] text-text shadow-card"
                  // Stays readable when the map is small.
                  style={{
                    left,
                    top,
                    transform: `translate(-50%, -50%) scale(${Math.max(1, 1 / zoom)})`,
                  }}
                >
                  <span className="truncate">{envVars[0]}</span>
                  {envVars.length > 1 && <span>+{envVars.length - 1}</span>}
                </span>
              ))}
            </div>
          </div>
        </div>
      </div>
      <div className="absolute top-4 left-4 flex flex-col divide-y divide-line overflow-hidden rounded-md border border-line-strong/70 bg-raised shadow-card">
        <Tool label="Larger" icon={Plus} use={() => setChosen(clamp(zoom + 0.15))} />
        <Tool label="Smaller" icon={Minus} use={() => setChosen(clamp(zoom - 0.15))} />
        <Tool label="Fit" icon={Maximize} use={() => setChosen(undefined)} />
      </div>
    </div>
  )
}

function Tool({ label, icon: Icon, use }: { label: string; icon: typeof Plus; use: () => void }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      className="grid size-9 cursor-pointer place-items-center text-muted -outline-offset-2 transition-colors hover:bg-selected hover:text-text"
      onClick={use}
    >
      <Icon size={16} />
    </button>
  )
}

type WordsProps = { item: Item; more: More; focus: (on: boolean) => void }

function Words({ item, more, focus }: WordsProps) {
  const state = stateOf(item, more)
  const { deploy } = more
  const now = useNow()
  return (
    <>
      <span className="flex items-center gap-3">
        <AppTile id={item.id} of={markOf(item, more)} />
        <span className="min-w-0 flex-1 leading-snug">
          <ItemLink
            item={item}
            focus={focus}
            className="block truncate text-base font-semibold after:absolute after:inset-0 after:rounded-lg"
          >
            {item.name}
          </ItemLink>
          <span className="block truncate text-muted">{lineOf(item, more)}</span>
        </span>
      </span>
      {state && (
        <StateLine look={state.look} word={state.word}>
          {deploy && ago(deploy.live_at ?? deploy.created_at, now)}
        </StateLine>
      )}
    </>
  )
}

/** The ground moves with the mouse, as on other maps. Fingers and the keyboard scroll as always. */
function useDrag() {
  const from = useRef<{ x: number; y: number; left: number; top: number }>(undefined)
  return {
    onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
      const element = event.currentTarget
      if (event.pointerType !== 'mouse' || event.button !== 0) return
      if ((event.target as Element).closest('li')) return
      from.current = {
        x: event.clientX,
        y: event.clientY,
        left: element.scrollLeft,
        top: element.scrollTop,
      }
      element.setPointerCapture(event.pointerId)
    },
    onPointerMove: (event: PointerEvent<HTMLDivElement>) => {
      const start = from.current
      if (!start) return
      event.currentTarget.scrollTo(
        start.left - event.clientX + start.x,
        start.top - event.clientY + start.y,
      )
    },
    onPointerUp: () => {
      from.current = undefined
    },
    onPointerCancel: () => {
      from.current = undefined
    },
  }
}
