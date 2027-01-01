/** Where the map stands behind its window: a point on the map is at `x + point * zoom`. */
export type View = { x: number; y: number; zoom: number }

export type Rect = { x: number; y: number; width: number; height: number }

/** The part of the window that no button covers, and the whole window. */
export type Room = {
  left: number
  top: number
  width: number
  height: number
  full: { width: number; height: number }
}

const SMALLEST = 0.2
const LARGEST = 2
/** So much of the cards always stays in sight. */
const KEPT = 80

const between = (low: number, value: number, high: number) => Math.min(high, Math.max(low, value))

/** Zooms, and keeps the point of the window where it is. */
export function zoomAt(view: View, wanted: number, point: { x: number; y: number }): View {
  const zoom = between(SMALLEST, wanted, LARGEST)
  const by = zoom / view.zoom
  return {
    x: point.x - (point.x - view.x) * by,
    y: point.y - (point.y - view.y) * by,
    zoom,
  }
}

function place(bounds: Rect, room: Room, wanted: number): View {
  const zoom = between(SMALLEST, wanted, 1.1)
  const spare = room.height - bounds.height * zoom
  return {
    x: room.left + (room.width - bounds.width * zoom) / 2 - bounds.x * zoom,
    y: room.top + Math.max(0, spare / 2) - bounds.y * zoom,
    zoom,
  }
}

/** How a map starts. A tall one begins at its top, or its words would be too small. */
export const fitWidth = (bounds: Rect, room: Room) =>
  place(bounds, room, Math.max(0.3, room.width / bounds.width))

export const fitAll = (bounds: Rect, room: Room) =>
  place(bounds, room, Math.min(room.width / bounds.width, room.height / bounds.height))

/** Stops before the last card leaves the window. */
export function keepNear(view: View, bounds: Rect, full: Room['full']): View {
  const keep = (at: number, start: number, size: number, window: number) =>
    between(KEPT - (start + size) * view.zoom, at, window - KEPT - start * view.zoom)
  return {
    x: keep(view.x, bounds.x, bounds.width, full.width),
    y: keep(view.y, bounds.y, bounds.height, full.height),
    zoom: view.zoom,
  }
}

/** Moves like a page that scrolls. The same view comes back if there is nothing more that way. */
export function scroll(view: View, dx: number, dy: number, bounds: Rect, room: Room): View {
  const move = (
    at: number,
    by: number,
    start: number,
    size: number,
    from: number,
    space: number,
  ) =>
    by > 0
      ? Math.max(at - by, Math.min(at, from + space - (start + size) * view.zoom))
      : Math.min(at - by, Math.max(at, from - start * view.zoom))
  const x = move(view.x, dx, bounds.x, bounds.width, room.left, room.width)
  const y = move(view.y, dy, bounds.y, bounds.height, room.top, room.height)
  return x === view.x && y === view.y ? view : { x, y, zoom: view.zoom }
}

/** Moves only as far as it takes to see a card. */
export function reveal(view: View, card: Rect, room: Room): View {
  const move = (at: number, start: number, size: number, from: number, space: number) => {
    const low = from - start * view.zoom
    const high = from + space - (start + size) * view.zoom
    return at < low ? low : at > high ? Math.max(low, high) : at
  }
  // A card under the buttons is still in sight, so the sides count as a whole.
  const x = move(view.x, card.x, card.width, 0, room.full.width)
  const y = move(view.y, card.y, card.height, room.top, room.height)
  return x === view.x && y === view.y ? view : { x, y, zoom: view.zoom }
}
