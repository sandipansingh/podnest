import { type RefObject, useLayoutEffect } from 'react'
import { lessMotion } from './motion'

type Place = { left: number; top: number; width: number; height: number }

const placeOf = (it: HTMLElement): Place => ({
  left: it.offsetLeft,
  top: it.offsetTop,
  width: it.offsetWidth,
  height: it.offsetHeight,
})

/** How a mark at `to` looks as if it still were at `from`. Its origin is the corner at the top left. */
export const asIf = (from: Place, to: Place) =>
  `translate(${from.left - to.left}px, ${from.top - to.top}px) scale(${from.width / to.width}, ${from.height / to.height})`

/**
 * Where the mark of a row was when its page went away. The tabs of most pages are made anew with
 * each page, and the mark goes on from there. Later it is another visit, and the mark stands still.
 */
const left = new Map<string, { place: Place; at: number }>()
const SAME_VISIT = 600

const MARKED = '[aria-current="page"], [aria-pressed="true"]'

/**
 * Lets the mark of the chosen tab or link slide to the next chosen one. The mark is the `part` of
 * it, such as `::after`, with its origin at the top left. Only the browser moves it, React does not
 * draw again.
 */
export function useSlide(
  row: RefObject<HTMLElement | null>,
  name: string,
  part: '::before' | '::after',
) {
  useLayoutEffect(() => {
    const it = row.current
    if (!it) return
    let chosen: HTMLElement | undefined
    let place: Place | undefined
    const before = left.get(name)
    if (before && performance.now() - before.at < SAME_VISIT) place = before.place
    const follow = () => {
      const now = it.querySelector<HTMLElement>(MARKED)
      if (!now || now === chosen) return
      const from = place
      chosen = now
      place = placeOf(now)
      // A hidden one has no size, such as in the closed menu of a phone.
      if (!from?.width || !place.width || lessMotion()) return
      if (from.left === place.left && from.top === place.top) return
      now.animate([{ transform: asIf(from, place) }, { transform: 'none' }], {
        duration: 220,
        easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
        pseudoElement: part,
      })
    }
    follow()
    const marks = new MutationObserver(follow)
    marks.observe(it, {
      childList: true,
      subtree: true,
      attributeFilter: ['aria-current', 'aria-pressed'],
    })
    return () => {
      marks.disconnect()
      if (place) left.set(name, { place, at: performance.now() })
    }
  }, [row, name, part])
}
