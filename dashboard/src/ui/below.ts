import { type CSSProperties, type RefObject, useLayoutEffect, useState } from 'react'

type Element = RefObject<HTMLElement | null>

/**
 * Shows a `popover="manual"` at a field: above everything, also above the window it stands in, and
 * never cut off by a table. Give the answer to it as `style`. It is as wide as the field.
 */
export function useBelow(field: Element, menu: Element, width?: number): CSSProperties {
  const [where, setWhere] = useState<CSSProperties>({})
  useLayoutEffect(() => {
    const element = menu.current
    if (!element) return
    element.showPopover()
    let last = ''
    let next = 0
    // The field moves when the page scrolls, a window grows or a phone shows its keyboard. Looking
    // at it in every frame misses none of these, and ends when the menu closes.
    const lay = () => {
      next = requestAnimationFrame(lay)
      const box = field.current?.getBoundingClientRect()
      if (!box) return
      const place = placeFor(box, element.scrollHeight + 2, width)
      const now = JSON.stringify(place)
      if (now !== last) setWhere(place)
      last = now
    }
    lay()
    return () => cancelAnimationFrame(next)
  }, [field, menu, width])
  return where
}

/** Below the field, or above it where there is more room. Always inside the screen. */
function placeFor(field: DOMRect, height: number, wide = Math.max(field.width, 160)) {
  const [gap, edge] = [6, 8]
  const view = window.visualViewport
  const top = view?.offsetTop ?? 0
  const bottom = top + (view?.height ?? innerHeight)
  const below = bottom - field.bottom - gap - edge
  const above = field.top - top - gap - edge
  const up = below < Math.min(height, 240) && above > below
  return {
    left: Math.max(edge, Math.min(field.left, innerWidth - wide - edge)),
    ...(up ? { bottom: innerHeight - field.top + gap } : { top: field.bottom + gap }),
    width: wide,
    maxHeight: Math.max(120, Math.min(360, up ? above : below)),
  }
}
