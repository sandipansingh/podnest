import { LayoutGrid, Maximize, Minus, Plus, Undo2 } from 'lucide-react'
import { type CSSProperties, memo, useId, useMemo, useRef, useState } from 'react'
import { useNow } from '../../ui/now'
import { AppTile } from '../notes/AppTile'
import { ago } from '../deploys/words'
import { arrange, load, type Places, placesOf, save } from './arrange'
import type { Item } from './facts'
import { layout } from './layout'
import { ItemLink } from './links'
import { StateLine } from '../../ui/State'
import { lineOf, markOf, type More, stateOf } from './more'
import { useCanvas } from './useCanvas'

/** Between two dots of the ground. */
const DOTS = 22

type DrawingProps = {
  name: string
  /** The ID of the environment, if its cards can be moved. */
  environment?: string
  items: Item[]
  /** The one whose panel is open. */
  open?: string
  more: (id: string) => More
}

/** The items of one environment as cards on a ground without an end, with lines between them. */
export function Drawing({ name, environment, items, open, more }: DrawingProps) {
  const auto = useMemo(() => layout(items), [items])
  const [places, setPlaces] = useState(() => (environment ? load(environment) : undefined))
  const [untidy, setUntidy] = useState<Places>()
  const drawn = useMemo(() => arrange(auto, places), [auto, places])
  const { boxes, lines, size, bounds } = drawn

  // Several moves can come before React draws again.
  const latest = useRef(places)
  const put = (next: Places | undefined) => {
    latest.current = next
    setPlaces(next)
  }
  const keep = () => environment && save(environment, latest.current)
  const canvas = useCanvas({
    bounds,
    card: (key) => {
      const box = boxes.find((one) => one.key === key)
      return box && { x: box.x, y: box.y, ...size }
    },
    move: environment
      ? (key, by) => {
          // From the first move on, the others also stay where they are, whatever is added later.
          const all = { ...placesOf(boxes), ...latest.current }
          const [x, y] = all[key]!
          put({ ...all, [key]: [x + by.x, y + by.y] })
          setUntidy(undefined)
        }
      : undefined,
    done: keep,
  })
  const tidy = (next: Places | undefined) => {
    setUntidy(next ? undefined : places)
    put(next)
    keep()
    canvas.start()
  }
  const { view } = canvas
  const dots = DOTS * view.zoom * (view.zoom < 0.5 ? 2 : 1)
  const help = useId()
  return (
    <div className="relative h-[max(32rem,calc(100dvh-12.25rem))] overflow-hidden border-b border-line bg-panel max-md:hidden">
      <section
        ref={canvas.ground}
        {...canvas.handlers}
        aria-label={`Canvas of ${name}`}
        aria-describedby={help}
        // The arrow keys move it, as they do in anything that scrolls.
        // oxlint-disable-next-line jsx-a11y/no-noninteractive-tabindex
        tabIndex={0}
        className={`relative size-full touch-none overflow-hidden bg-dots -outline-offset-2 select-none [-webkit-touch-callout:none] ${canvas.dragged ? 'cursor-grabbing' : 'cursor-grab active:cursor-grabbing'}`}
        style={{
          backgroundPosition: `${view.x}px ${view.y}px`,
          backgroundSize: `${dots}px ${dots}px`,
        }}
      >
        <p id={help} className="sr-only">
          The arrow keys move the canvas.
          {environment && ' On a card, Shift and an arrow key move the card.'}
        </p>
        <div
          className="absolute top-0 left-0 origin-top-left"
          style={
            {
              '--zoom': view.zoom,
              transform: `translate(${view.x}px, ${view.y}px) scale(${view.zoom})`,
            } as CSSProperties
          }
        >
          <Cards
            name={name}
            boxes={boxes}
            lines={lines}
            size={size}
            more={more}
            open={open}
            dragged={canvas.dragged}
          />
        </div>
      </section>
      <div className="absolute top-4 left-4 flex flex-col divide-y divide-line overflow-hidden rounded-md border border-line-strong/70 bg-raised shadow-card">
        <Tool label="Larger" icon={Plus} use={canvas.larger} />
        <Tool label="Smaller" icon={Minus} use={canvas.smaller} />
        <Tool label="Fit" icon={Maximize} use={canvas.fit} />
        {places && <Tool label="Tidy up" icon={LayoutGrid} use={() => tidy(undefined)} />}
        {untidy && <Tool label="Undo tidy up" icon={Undo2} use={() => tidy(untidy)} />}
      </div>
    </div>
  )
}

type CardsProps = Pick<ReturnType<typeof arrange>, 'boxes' | 'lines' | 'size'> & {
  name: string
  more: (id: string) => More
  open: string | undefined
  dragged: string | undefined
}

/** Apart from the ground, so that nothing here is drawn again while that moves. */
const Cards = memo(function Cards(props: CardsProps) {
  const { name, boxes, lines, size, more, open, dragged } = props
  const [pointed, setPointed] = useState<string>()
  const [line, setLine] = useState<string>()
  const mark = useId()
  const near = dragged ?? pointed ?? open
  // The names of env vars only show for what somebody points at, or they would cover the lines.
  const isNear = ({ key, from, to }: { key: string; from: string; to: string }) =>
    line ? key === line : from === near || to === near
  return (
    <>
      <svg
        aria-hidden="true"
        width="1"
        height="1"
        className="absolute top-0 left-0 overflow-visible fill-none"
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
          <Card
            key={key}
            item={item}
            x={x}
            y={y}
            size={size}
            more={more}
            look={key === dragged ? 'dragged' : key === open ? 'open' : 'plain'}
            point={setPointed}
          />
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
              transform: 'translate(-50%, -50%) scale(max(1, 1 / var(--zoom)))',
            }}
          >
            <span className="truncate">{envVars[0]}</span>
            {envVars.length > 1 && <span>+{envVars.length - 1}</span>}
          </span>
        ))}
      </div>
    </>
  )
})

type CardProps = {
  item: Item
  x: number
  y: number
  size: { width: number; height: number }
  more: (id: string) => More
  look: 'dragged' | 'open' | 'plain'
  point: (id: string | undefined) => void
}

const LOOKS = {
  dragged: 'z-10 border-text shadow-over',
  open: 'border-text shadow-card',
  plain: 'border-line-strong/70 shadow-card',
}

const Card = memo(function Card({ item, x, y, size, more, look, point }: CardProps) {
  return (
    <li
      data-card={item.id}
      onPointerEnter={() => point(item.id)}
      onPointerLeave={() => point(undefined)}
      className={`absolute flex flex-col justify-between rounded-lg border bg-raised p-4 transition-colors ${LOOKS[look]} ${item.to ? 'hover:border-muted hover:bg-selected' : ''}`}
      style={{ left: x, top: y, ...size }}
    >
      <Words item={item} more={more(item.id)} focus={(on) => point(on ? item.id : undefined)} />
    </li>
  )
})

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
