/** How well a name fits, where 0 is best. */
function rank(name: string, wanted: string) {
  if (name === wanted) return 0
  if (name.startsWith(wanted)) return 1
  const words = name.split(/[^\p{L}\p{N}]+/u)
  return words.some((word) => word.startsWith(wanted)) ? 2 : 3
}

/** What has the text in its name, best first, and `most` of them. Without a text, the first ones. */
export function find<T extends { title: string }>(all: T[], text: string, most: number): T[] {
  const wanted = text.trim().toLowerCase()
  if (!wanted) return all.slice(0, most)
  return all
    .map((one) => ({ one, name: one.title.toLowerCase() }))
    .filter(({ name }) => name.includes(wanted))
    .toSorted(
      (a, b) => rank(a.name, wanted) - rank(b.name, wanted) || a.name.length - b.name.length,
    )
    .slice(0, most)
    .map(({ one }) => one)
}

/** Ctrl or Cmd with K. A keyboard with letters such as Л has its K where others have it. */
export function opensSearch({ ctrlKey, metaKey, key, code }: KeyboardEvent) {
  if (!ctrlKey && !metaKey) return false
  const isLatin = /^[\x20-\x7e]$/.test(key)
  return isLatin ? key.toLowerCase() === 'k' : code === 'KeyK'
}
