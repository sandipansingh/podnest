type View = {
  /** How far it is scrolled, and how high it is, in pixels. */
  top: number
  height: number
  count: number
  /** The height of one row. */
  row: number
  /** How many more to draw above and below, so that quick scrolling shows no gaps. */
  extra: number
}

/** The first row to draw, and the one after the last. */
export function rowsInView({ top, height, count, row, extra }: View): [number, number] {
  const fit = Math.ceil(height / row)
  const first = Math.max(0, Math.min(Math.floor(top / row), count - fit))
  return [Math.max(0, first - extra), Math.min(count, first + fit + extra)]
}

/** More marks in one line help nobody, and slow the page down. */
const MOST_MARKS = 50

/** Divides a text into what was searched for and the rest. `at` is where a part starts. */
export function parts(text: string, search: string) {
  const all: { at: number; text: string; found: boolean }[] = []
  let done = 0
  if (search !== '') {
    const pattern = new RegExp(search.replace(/[.*+?^${}()|[\]\\]/g, String.raw`\$&`), 'gi')
    for (const match of text.matchAll(pattern)) {
      if (match.index > done)
        all.push({ at: done, text: text.slice(done, match.index), found: false })
      all.push({ at: match.index, text: match[0], found: true })
      done = match.index + match[0].length
      if (all.length >= 2 * MOST_MARKS) break
    }
  }
  if (done < text.length) all.push({ at: done, text: text.slice(done), found: false })
  return all
}
