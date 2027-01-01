import { type Box, type layout, type Line, spread } from './layout'
import type { Rect } from './view'

/** Where somebody put the cards, by the ID of the service. */
export type Places = Record<string, [x: number, y: number]>

type Layout = ReturnType<typeof layout>
type Side = 'left' | 'right' | 'top' | 'bottom'
type End = { line: Line; box: Box; other: Box; side: Side; at: number }

const GAP = 28
const MOST_APART = 28
const CURVE = 40

export const placesOf = (boxes: Box[]): Places =>
  Object.fromEntries(boxes.map(({ key, x, y }) => [key, [x, y]]))

/**
 * The automatic map, with the cards where somebody put them. A card that is new since then keeps
 * its automatic place if that is free, and else goes below the others.
 */
export function arrange(auto: Layout, saved: Places | undefined) {
  const { size } = auto
  if (!saved) {
    return { ...auto, bounds: { x: 0, y: 0, width: auto.width, height: auto.height } }
  }
  const placed = auto.boxes.flatMap((box) => {
    const at = saved[box.key]
    return at ? [{ ...box, x: at[0], y: at[1] }] : []
  })
  const covers = (a: Box, b: Box) =>
    Math.abs(a.x - b.x) < size.width && Math.abs(a.y - b.y) < size.height
  for (const box of auto.boxes) {
    if (saved[box.key]) continue
    const free = !placed.some((one) => covers(one, box))
    const below = Math.max(...placed.map(({ y }) => y)) + size.height + GAP
    placed.push(free ? box : { ...box, y: below })
  }
  const before = new Map(auto.boxes.map((box) => [box.key, box]))
  const now = new Map(placed.map((box) => [box.key, box]))
  const stayed = (id: string) =>
    before.get(id)!.x === now.get(id)!.x && before.get(id)!.y === now.get(id)!.y

  const ends: [End, End][] = auto.lines
    .filter(({ from, to }) => !stayed(from) || !stayed(to))
    .map((line) => {
      const [from, to] = [now.get(line.from)!, now.get(line.to)!]
      const [out, into] = sides(from, to, size)
      return [
        { line, box: from, other: to, side: out, at: 0 },
        { line, box: to, other: from, side: into, at: 0 },
      ]
    })
  divide(ends.flat(), size)
  const drawn = new Map(ends.map((pair) => [pair[0].line.key, draw(...pair, size)]))
  const lines = auto.lines.map((line) => ({ ...line, ...drawn.get(line.key) }))
  spread(lines)
  return { boxes: placed, lines, size, bounds: around(placed, size) }
}

function around(boxes: Box[], size: Layout['size']): Rect {
  const x = Math.min(...boxes.map((box) => box.x))
  const y = Math.min(...boxes.map((box) => box.y))
  return {
    x,
    y,
    width: Math.max(...boxes.map((box) => box.x)) + size.width - x,
    height: Math.max(...boxes.map((box) => box.y)) + size.height - y,
  }
}

/** The sides of two boxes that face each other. */
function sides(from: Box, to: Box, size: Layout['size']): [Side, Side] {
  const right = to.x - (from.x + size.width)
  const left = from.x - (to.x + size.width)
  const down = to.y - (from.y + size.height)
  const up = from.y - (to.y + size.height)
  const most = Math.max(right, left, down, up)
  // The map reads from side to side, as long as a line has room for its curve there.
  if (right >= CURVE || most === right) return ['right', 'left']
  if (left >= CURVE || most === left) return ['left', 'right']
  return most === down ? ['bottom', 'top'] : ['top', 'bottom']
}

const upright = (side: Side) => side === 'left' || side === 'right'

/** Gives every line its own place on the side of a box, in the order of where the lines go. */
function divide(ends: End[], size: Layout['size']) {
  const groups = new Map<string, End[]>()
  for (const end of ends) {
    const key = `${end.box.key} ${end.side}`
    groups.set(key, [...(groups.get(key) ?? []), end])
  }
  for (const group of groups.values()) {
    const along = upright(group[0]!.side) ? 'y' : 'x'
    const length = along === 'y' ? size.height : size.width
    const step = Math.min(MOST_APART, length / (group.length + 1))
    const sorted = group.toSorted((a, b) => a.other[along] - b.other[along])
    for (const [i, end] of sorted.entries()) {
      end.at = end.box[along] + length / 2 + (i - (sorted.length - 1) / 2) * step
    }
  }
}

function draw(from: End, to: End, size: Layout['size']): Pick<Line, 'path' | 'middle'> {
  const point = ({ box, side, at }: End): [number, number] => {
    if (upright(side)) return [side === 'left' ? box.x : box.x + size.width, at]
    return [at, side === 'top' ? box.y : box.y + size.height]
  }
  const [x1, y1] = point(from)
  const [x2, y2] = point(to)
  const middle: [number, number] = [(x1 + x2) / 2, (y1 + y2) / 2]
  const [mx, my] = middle
  const curve = upright(from.side) ? `${mx} ${y1}, ${mx} ${y2}` : `${x1} ${my}, ${x2} ${my}`
  return { path: `M ${x1} ${y1} C ${curve}, ${x2} ${y2}`, middle }
}

const nameOf = (environment: string) => `podnest-map ${environment}`

/** Only in this browser. Without storage, the map is the automatic one. */
export function load(environment: string): Places | undefined {
  try {
    const found: unknown = JSON.parse(localStorage.getItem(nameOf(environment)) ?? 'null')
    if (typeof found !== 'object' || found === null) return undefined
    const all = Object.values(found)
    const fine = all.every(
      (at) => Array.isArray(at) && at.length === 2 && at.every((one) => Number.isFinite(one)),
    )
    return fine && all.length > 0 ? (found as Places) : undefined
  } catch {
    return undefined
  }
}

export function save(environment: string, places: Places | undefined) {
  try {
    if (places) localStorage.setItem(nameOf(environment), JSON.stringify(places))
    else localStorage.removeItem(nameOf(environment))
  } catch {
    // The cards still move, until the page is loaded again.
  }
}
