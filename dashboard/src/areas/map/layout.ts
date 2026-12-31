import type { Item } from './facts'

type Domain = Item['domains'][number]

export type Box = { key: string; x: number; y: number } & (
  { item: Item; domain?: undefined } | { item: Item; domain: Domain }
)

export type Line = {
  key: string
  path: string
  /** The env vars that make the connection, and where their names stand. */
  envVars: string[]
  middle: Point
}

const size = { width: 208, height: 64 }
// Between two columns stands the name of an env var.
const gap = { x: 128, y: 24 }
const PER_ROW = 5
const ROW_GAP = 24
const NAME_HEIGHT = 26

/** A place in a column that keeps a long line away from the boxes there. */
type Bend = { key: string; x: number; y: number; bend: true }
type Slot = Box | Bend

/**
 * Says where everything stands. From left to right: domains, the services they lead to, and what
 * those use. What has no connection stands in rows below.
 */
export function layout(items: Item[]) {
  const shown = new Set(items.map((item) => item.id))
  const uses = new Map(
    items.map((item) => [item.id, item.uses.map(({ id }) => id).filter((id) => shown.has(id))]),
  )
  const used = new Set([...uses.values()].flat())
  const joined = (item: Item) =>
    item.domains.length > 0 || used.has(item.id) || uses.get(item.id)!.length > 0
  const connected = items.filter(joined)

  const depth = depths(connected, uses, used)
  const columns: Slot[][] = [[]]
  const add = (slot: Slot, column: number) => {
    while (columns.length <= column) columns.push([])
    columns[column]!.push(slot)
  }
  const columnOf = new Map<string, number>()
  for (const item of connected) {
    columnOf.set(item.id, depth.get(item.id)! + 1)
    add({ key: item.id, item, x: 0, y: 0 }, columnOf.get(item.id)!)
    for (const domain of item.domains) {
      columnOf.set(domain.id, 0)
      add({ key: domain.id, item, domain, x: 0, y: 0 }, 0)
    }
  }

  // Each line as the keys it passes, and for each key the ones to its left.
  const left = new Map<string, string[]>()
  const routes = connected
    .flatMap((item) => [
      ...item.domains.map((domain) => [domain.id, item.id, []] as const),
      ...item.uses
        .filter(({ id }) => shown.has(id))
        .map(({ id, envVars }) => [item.id, id, envVars] as const),
    ])
    .map(([from, to, envVars]) => {
      const key = `${from} ${to}`
      // In a circle, a line can also lead back to the left.
      const back = columnOf.get(from)! > columnOf.get(to)!
      const [start, end] = back ? [to, from] : [from, to]
      const stops = [start]
      for (let at = columnOf.get(start)! + 1; at < columnOf.get(end)!; at++) {
        const bend: Bend = { key: `${key} ${at}`, x: 0, y: 0, bend: true }
        add(bend, at)
        stops.push(bend.key)
      }
      stops.push(end)
      for (const [i, stop] of stops.entries()) {
        if (i > 0) left.set(stop, [...(left.get(stop) ?? []), stops[i - 1]!])
      }
      return { key, back, stops, envVars: [...envVars] }
    })

  // An empty column, as without domains, takes no space.
  const filled = columns.filter((column) => column.length > 0)
  const at = new Map<string, Slot>()
  let height = 0
  for (const [index, column] of filled.entries()) {
    // Sorted by where the connections to the left stand, so that few lines cross.
    const wishes = new Map(
      column.map((slot) => {
        const from = (left.get(slot.key) ?? []).map((key) => at.get(key)!.y)
        return [slot, from.reduce((sum, y) => sum + y, 0) / Math.max(1, from.length)]
      }),
    )
    let y = 0
    for (const slot of column.toSorted((a, b) => wishes.get(a)! - wishes.get(b)!)) {
      slot.x = index * (size.width + gap.x)
      slot.y = y
      at.set(slot.key, slot)
      y += gap.y + (isBox(slot) ? size.height : 0)
    }
    height = Math.max(height, y)
  }

  const rest = items
    .filter((item) => !joined(item))
    .map((item, i) => ({
      key: item.id,
      item,
      x: (i % PER_ROW) * (size.width + ROW_GAP),
      y: height + Math.floor(i / PER_ROW) * (size.height + ROW_GAP),
    }))
  const boxes: Box[] = [...filled.flatMap((column) => column.filter(isBox)), ...rest]
  boxes.sort((a, b) => a.x - b.x || a.y - b.y)
  const lines = routes.map(({ key, back, stops, envVars }): Line => {
    const slots = stops.map((stop) => at.get(stop)!)
    return { key, envVars, ...draw(slots, back) }
  })
  spread(lines)
  return {
    boxes,
    lines,
    size,
    width: Math.max(0, ...boxes.map((box) => box.x + size.width)),
    height: Math.max(0, ...boxes.map((box) => box.y + size.height)),
  }
}

const isBox = (slot: Slot): slot is Box => !('bend' in slot)

type Point = [x: number, y: number]

/** Moves names down that would cover each other. Lines into one box meet closely. */
function spread(lines: Line[]) {
  const lowest = new Map<number, number>()
  const named = lines.filter((line) => line.envVars.length > 0)
  for (const line of named.toSorted((a, b) => a.middle[1] - b.middle[1])) {
    const [x, y] = line.middle
    const free = Math.max(y, (lowest.get(x) ?? -Infinity) + NAME_HEIGHT)
    lowest.set(x, free)
    line.middle = [x, free]
  }
}

/** A line from the first slot to the last one, or the other way round. */
function draw(slots: Slot[], back: boolean) {
  const points = slots.flatMap((slot, i): Point[] => {
    const y = isBox(slot) ? slot.y + size.height / 2 : slot.y
    const enter: Point = [slot.x, y]
    const leave: Point = [slot.x + size.width, y]
    if (i === 0) return [leave]
    return i === slots.length - 1 ? [enter] : [enter, leave]
  })
  if (back) points.reverse()
  // In the space before the last box, where each line is alone.
  const [last, before] = [points.at(back ? 1 : -1)!, points.at(back ? 0 : -2)!]
  const middle: Point = [(last[0] + before[0]) / 2, (last[1] + before[1]) / 2]
  const [first, ...others] = points
  let [x, y] = first!
  let path = `M ${x} ${y}`
  for (const [nextX, nextY] of others) {
    const half = (x + nextX) / 2
    path += ` C ${half} ${y}, ${half} ${nextY}, ${nextX} ${nextY}`
    ;[x, y] = [nextX, nextY]
  }
  return { path, middle }
}

/** How many steps each one stands behind the ones that nothing uses. A circle is cut open. */
function depths(items: Item[], uses: Map<string, string[]>, used: Set<string>) {
  const order: string[] = []
  const state = new Map<string, 'open' | 'done'>()
  const ahead = new Map<string, string[]>()
  const visit = (id: string) => {
    state.set(id, 'open')
    const next = uses.get(id)!.filter((to) => state.get(to) !== 'open')
    ahead.set(id, next)
    for (const to of next) if (!state.has(to)) visit(to)
    state.set(id, 'done')
    order.push(id)
  }
  const first = items.filter((item) => !used.has(item.id))
  for (const { id } of [...first, ...items]) if (!state.has(id)) visit(id)

  const depth = new Map<string, number>()
  for (const id of order.toReversed()) {
    const own = depth.get(id) ?? 0
    depth.set(id, own)
    for (const to of ahead.get(id)!) depth.set(to, Math.max(depth.get(to) ?? 0, own + 1))
  }
  return depth
}
