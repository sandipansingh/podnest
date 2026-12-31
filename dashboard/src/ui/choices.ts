/** One line of an open dropdown. */
export type Item = {
  /** Its place in the field itself. */
  index: number
  text: string
  /** The title that stands above it, if it begins a group. */
  title?: string
  /** Shows, but cannot be chosen. */
  off: boolean
}

/** The choices of a field, as they are right now. */
export function itemsOf(select: HTMLSelectElement): Item[] {
  let last: string | undefined
  return [...select.options].flatMap((option, index) => {
    // "Choose one" stands in the field already.
    if (option.hidden || (option.disabled && option.value === '')) return []
    const group = option.parentElement instanceof HTMLOptGroupElement ? option.parentElement : null
    const title = group?.label === last ? undefined : group?.label
    last = group?.label
    return [{ index, text: option.text, title, off: option.disabled || Boolean(group?.disabled) }]
  })
}

/** The next one in this direction that can be chosen. Without one, it stays. */
export function stepFrom(items: Item[], at: number, way: 1 | -1): number {
  for (let next = at + way; next >= 0 && next < items.length; next += way)
    if (!items[next]?.off) return next
  return at
}

/** Where someone gets by typing the start of a choice. The same letter again goes to the next one. */
export function startingWith(items: Item[], at: number, typed: string): number {
  const start = typed.length > 1 ? at : at + 1
  for (let i = 0; i < items.length; i++) {
    const next = (Math.max(0, start) + i) % items.length
    const item = items[next]
    if (item && !item.off && item.text.toLowerCase().startsWith(typed.toLowerCase())) return next
  }
  return at
}
