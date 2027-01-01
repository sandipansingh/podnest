import {
  type FocusEvent,
  type KeyboardEvent,
  type MouseEvent,
  type PointerEvent,
  useCallback,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import {
  fitAll,
  fitWidth,
  keepNear,
  type Rect,
  reveal,
  type Room,
  scroll,
  type View,
  zoomAt,
} from './view'

/** The buttons on the left and the activity on the right stand over the ground. */
const PADDING = 40
const LEFT = 72
const RIGHT = 280
/** A hand that only clicks also moves the mouse a little. */
const CLICK = 4
const STEP = 22
const ARROWS: Record<string, [number, number]> = {
  ArrowLeft: [-1, 0],
  ArrowRight: [1, 0],
  ArrowUp: [0, -1],
  ArrowDown: [0, 1],
}

type Point = { x: number; y: number }

type Options = {
  bounds: Rect
  /** Where a card stands. */
  card: (key: string) => Rect | undefined
  /** Moves a card on the map. Without it, cards stay and only the ground moves. */
  move?: ((key: string, by: Point) => void) | undefined
  /** After the last step of a move. */
  done: () => void
}

/** A card says which one it is with `data-card`. */
const cardAt = (target: EventTarget) =>
  (target as Element).closest<HTMLElement>('[data-card]')?.dataset.card

/** Moves and zooms a map with the mouse, a touchpad, fingers and the keyboard. */
export function useCanvas({ bounds, card, move, done }: Options) {
  const [space, setSpace] = useState<Room>()
  // Without a choice, the map fits by itself, also when the window changes.
  const [chosen, setChosen] = useState<View>()
  const [dragged, setDragged] = useState<string>()
  const current = !space
    ? { x: LEFT, y: PADDING, zoom: 1 }
    : chosen
      ? keepNear(chosen, bounds, space.full)
      : fitWidth(bounds, space)

  // Several events can come before React draws again.
  const now = useRef({ view: current, bounds, room: space })
  useLayoutEffect(() => {
    now.current = { view: current, bounds, room: space }
  })
  const change = useCallback((next: (view: View, room: Room) => View) => {
    const { view: before, bounds: all, room } = now.current
    if (!room) return false
    const after = next(before, room)
    if (after === before) return false
    now.current.view = keepNear(after, all, room.full)
    setChosen(now.current.view)
    return true
  }, [])

  const ground = useCallback(
    (element: HTMLDivElement) => {
      const wide = matchMedia('(min-width: 90rem)')
      const watch = new ResizeObserver(() => {
        const full = { width: element.clientWidth, height: element.clientHeight }
        if (full.width === 0) return
        setSpace({
          left: LEFT,
          top: PADDING,
          width: full.width - LEFT - (wide.matches ? RIGHT : PADDING),
          height: full.height - 2 * PADDING,
          full,
        })
      })
      watch.observe(element)

      const inside = (event: { clientX: number; clientY: number }) => {
        const { left, top } = element.getBoundingClientRect()
        return { x: event.clientX - left, y: event.clientY - top }
      }
      // React's own wheel events cannot keep the page from moving.
      const onWheel = (event: WheelEvent) => {
        const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16 : 1
        const [dx, dy] = [event.deltaX * unit, event.deltaY * unit]
        // Two fingers that pinch on a touchpad also arrive as a wheel with Ctrl.
        if (event.ctrlKey || event.metaKey) {
          event.preventDefault()
          const by = Math.exp(-Math.max(-30, Math.min(30, dy)) / 100)
          change((view) => zoomAt(view, view.zoom * by, inside(event)))
          return
        }
        const [x, y] = event.shiftKey && dx === 0 ? [dy, 0] : [dx, dy]
        if (change((view, room) => scroll(view, x, y, now.current.bounds, room)))
          event.preventDefault()
      }
      // Safari has its own events for a pinch on a touchpad.
      let first = 1
      const onGesture = (event: Event) => {
        event.preventDefault()
        // Fingers on a screen are followed as pointers.
        if (pointers.current.size > 0) return
        const { scale, clientX, clientY } = event as MouseEventInit & Event & { scale: number }
        if (event.type === 'gesturestart') first = now.current.view.zoom
        else
          change((view) =>
            zoomAt(view, first * scale, inside({ clientX: clientX!, clientY: clientY! })),
          )
      }
      // The browser scrolls to what it found on the page or what got the focus.
      const onScroll = () => absorb(element, change)
      element.addEventListener('wheel', onWheel, { passive: false })
      element.addEventListener('gesturestart', onGesture)
      element.addEventListener('gesturechange', onGesture)
      element.addEventListener('scroll', onScroll)
      return () => {
        watch.disconnect()
        element.removeEventListener('wheel', onWheel)
        element.removeEventListener('gesturestart', onGesture)
        element.removeEventListener('gesturechange', onGesture)
        element.removeEventListener('scroll', onScroll)
      }
    },
    [change],
  )

  const pointers = useRef(new Map<number, Point>())
  const held = useRef<{ card: string | undefined; start: Point; moved: boolean }>(undefined)

  const release = (event: PointerEvent<HTMLDivElement>) => {
    if (!pointers.current.delete(event.pointerId)) return
    if (pointers.current.size > 0) return
    const last = held.current
    setDragged(undefined)
    if (last?.moved && last.card) done()
    // The click of this same press comes right after, and is not meant as one.
    setTimeout(() => {
      if (held.current === last) held.current = undefined
    })
  }

  const handlers = {
    onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) return
      const at = { x: event.clientX, y: event.clientY }
      pointers.current.set(event.pointerId, at)
      if (pointers.current.size === 1) {
        held.current = { card: move && cardAt(event.target), start: at, moved: false }
      } else if (held.current) {
        // A second finger zooms. What the first one moved stays there.
        if (held.current.moved && held.current.card) done()
        held.current = { card: undefined, start: at, moved: true }
        setDragged(undefined)
      }
    },
    onPointerMove: (event: PointerEvent<HTMLDivElement>) => {
      const before = pointers.current.get(event.pointerId)
      const hold = held.current
      if (!before || !hold) return
      const at = { x: event.clientX, y: event.clientY }
      if (!hold.moved) {
        if (Math.hypot(at.x - hold.start.x, at.y - hold.start.y) < CLICK) return
        hold.moved = true
        event.currentTarget.setPointerCapture(event.pointerId)
        setDragged(hold.card)
        // Or the map would fit itself again while a card moves.
        change((view) => ({ ...view }))
      }
      const other = [...pointers.current].find(([id]) => id !== event.pointerId)?.[1]
      pointers.current.set(event.pointerId, at)
      const by = { x: at.x - before.x, y: at.y - before.y }
      if (other) {
        const { left, top } = event.currentTarget.getBoundingClientRect()
        const apart = (one: Point) => Math.max(1, Math.hypot(one.x - other.x, one.y - other.y))
        const middle = { x: (at.x + other.x) / 2 - left, y: (at.y + other.y) / 2 - top }
        change((view) =>
          zoomAt(
            { ...view, x: view.x + by.x / 2, y: view.y + by.y / 2 },
            (view.zoom * apart(at)) / apart(before),
            middle,
          ),
        )
      } else if (hold.card) {
        const { zoom } = now.current.view
        move?.(hold.card, { x: by.x / zoom, y: by.y / zoom })
      } else change((view) => ({ ...view, x: view.x + by.x, y: view.y + by.y }))
    },
    onPointerUp: release,
    onPointerCancel: release,
    onClickCapture: (event: MouseEvent) => {
      if (!held.current?.moved) return
      event.preventDefault()
      event.stopPropagation()
    },
    onFocus: (event: FocusEvent<HTMLDivElement>) => {
      const key = cardAt(event.target)
      const at = key && card(key)
      if (!at || !event.target.matches(':focus-visible')) return
      absorb(event.currentTarget, change)
      change((view, room) => reveal(view, at, room))
    },
    onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => {
      const arrow = ARROWS[event.key]
      if (!arrow || event.ctrlKey || event.metaKey || event.altKey) return
      const [x, y] = arrow
      const key = cardAt(event.target)
      const at = key && card(key)
      if (at && move && event.shiftKey) {
        event.preventDefault()
        const by = { x: x * STEP, y: y * STEP }
        // Or the map would fit itself again, and the card would seem to stay.
        change((view) => ({ ...view }))
        move(key, by)
        done()
        change((view, room) => reveal(view, { ...at, x: at.x + by.x, y: at.y + by.y }, room))
      } else if (event.target === event.currentTarget) {
        event.preventDefault()
        change((view) => ({ ...view, x: view.x - x * 3 * STEP, y: view.y - y * 3 * STEP }))
      }
    },
  }

  const zoomBy = (by: number) =>
    change((view, { left, top, width, height }) =>
      zoomAt(view, view.zoom * by, { x: left + width / 2, y: top + height / 2 }),
    )
  return {
    ground,
    handlers,
    view: current,
    dragged,
    larger: () => zoomBy(1.2),
    smaller: () => zoomBy(1 / 1.2),
    fit: () => change((_, room) => fitAll(now.current.bounds, room)),
    /** Lets the map fit by itself again. */
    start: () => setChosen(undefined),
  }
}

/** Makes it a move of the map, so that the ground itself never scrolls. */
function absorb(element: HTMLElement, change: (next: (view: View) => View) => void) {
  const { scrollLeft: x, scrollTop: y } = element
  if (x === 0 && y === 0) return
  element.scrollTo(0, 0)
  change((view) => ({ ...view, x: view.x - x, y: view.y - y }))
}
