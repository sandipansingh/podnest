import type { Item } from './facts'

export type Box = { key: string; item: Item; x: number; y: number }

export type Line = {
  key: string
  /** The IDs of both ends. */
  from: string
  to: string
  path: string
  /** The env vars that make the connection, and where their names stand. */
  envVars: string[]
  middle: Point
}

const size = { width: 244, height: 120 }
// Between two columns stands the name of an env var.
const gap = { x: 104, y: 32 }
const PER_ROW = 4
const ROW_GAP = 28
const NAME_HEIGHT = 26
const NAME_WIDTH = 176
/** Between two lines at one side of a box. */
const MOST_APART = 28

/** A place in a column that keeps a long line away from the boxes there. */
type Bend = { key: string; x: number; y: number; bend: true }
type Slot = Box | Bend

/**
 * Says where everything stands. From left to right: who uses something, and what is used. What has no connection stands in rows below.
 */
export function layout(items: Item[]) {
  const shown = new Set(items.map((item) => item.id))
  const uses = new Map(
    items.map((item) => [item.id, item.uses.map(({ id }) => id).filter((id) => shown.has(id))]),
  )
  const used = new Set([...uses.values()].flat())
  const joined = (item: Item) => used.has(item.id) || uses.get(item.id)!.length > 0
  const connected = items.filter(joined)

  const depth = depths(connected, uses, used)
  const columns: Slot[][] = [[]]
  const add = (slot: Slot, column: number) => {
    while (columns.length <= column) columns.push([])
    columns[column]!.push(slot)
  }
  const columnOf = new Map<string, number>()
  for (const item of connected) {
    columnOf.set(item.id, depth.get(item.id)!)
    add({ key: item.id, item, x: 0, y: 0 }, columnOf.get(item.id)!)
  }

  // Each line as the keys it passes, and for each key the ones to its left.
  const left = new Map<string, string[]>()
  const routes = connected
    .flatMap((item) =>
      item.uses
        .filter(({ id }) => shown.has(id))
        .map(({ id, envVars }) => [item.id, id, envVars] as const),
    )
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
      return { key, from, to, back, stops, envVars: [...envVars] }
    })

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
  const doors = doorsOf(routes, at)
  const lines = routes.map(({ key, from, to, back, stops, envVars }): Line => {
    const slots = stops.map((stop) => at.get(stop)!)
    return { key, from, to, envVars, ...draw(slots, back, doors.get(key)!) }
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

/** Where a line leaves the box on its left, and where it enters the one on its right. */
type Doors = { out: number; in: number }

/** Gives every line its own place on the side of a box, in the order of where the lines go. */
function doorsOf(routes: { key: string; stops: string[] }[], at: Map<string, Slot>) {
  const doors = new Map(routes.map(({ key }) => [key, { out: 0, in: 0 }]))
  for (const side of ['out', 'in'] as const) {
    const end = side === 'out' ? 0 : -1
    const next = side === 'out' ? 1 : -2
    for (const box of new Set(routes.map(({ stops }) => stops.at(end)!))) {
      const here = routes.filter(({ stops }) => stops.at(end) === box)
      const height = (stop: string) => center(at.get(stop)!)
      here.sort((a, b) => height(a.stops.at(next)!) - height(b.stops.at(next)!))
      const step = Math.min(MOST_APART, size.height / (here.length + 1))
      for (const [i, { key }] of here.entries()) {
        doors.get(key)![side] = height(box) + (i - (here.length - 1) / 2) * step
      }
    }
  }
  return doors
}

const center = (slot: Slot) => (isBox(slot) ? slot.y + size.height / 2 : slot.y)

/** Moves names down that would cover each other. Only the names at one box show together. */
export function spread(lines: Line[]) {
  const done: Line[] = []
  for (const line of lines.toSorted((a, b) => a.middle[1] - b.middle[1])) {
    const [x, y] = line.middle
    const taken = done
      .filter(
        ({ from, to, middle }) =>
          Math.abs(middle[0] - x) < NAME_WIDTH &&
          [from, to].some((id) => id === line.from || id === line.to),
      )
      .map(({ middle }) => middle[1] + NAME_HEIGHT)
    line.middle = [x, Math.max(y, ...taken)]
    done.push(line)
  }
}

/** A line from the first slot to the last one, or the other way round. */
function draw(slots: Slot[], back: boolean, doors: Doors) {
  const points = slots.flatMap((slot, i): Point[] => {
    const enter: Point = [slot.x, center(slot)]
    const leave: Point = [slot.x + size.width, center(slot)]
    if (i === 0) return [[leave[0], doors.out]]
    return i === slots.length - 1 ? [[enter[0], doors.in]] : [enter, leave]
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
