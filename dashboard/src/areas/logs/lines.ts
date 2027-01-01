import type { LogLine, Stream } from '../../api/schema'

export type Filter = {
  search: string
  stream: Stream | null
  source: string | null
  /** Only lines from this time on, in milliseconds. */
  since: number | null
}

/** What the browser keeps at most. Older lines are dropped. */
const LIMITS = { most: 50_000, characters: 20_000_000 }

const keyOf = (line: LogLine) => `${line.at_ms} ${line.source} ${line.stream} ${line.text}`

const sizeOf = (lines: LogLine[]) => lines.reduce((sum, line) => sum + line.text.length, 0)

/**
 * The lines of one log and those that fit the filter. New lines are only checked once, so it stays
 * quick with very many. The arrays change in place: `version` tells when.
 */
export class LogLines {
  /** The lines that fit the filter, oldest first. */
  shown: LogLine[] = []
  /** How many of `shown` were dropped at the start since the filter was set. */
  shownDropped = 0
  /** How many lines were dropped in all. */
  dropped = 0
  paused = false
  sources: string[] = []
  version = 0

  #limits: typeof LIMITS
  #kept: LogLine[] = []
  #keptSize = 0
  #waiting: LogLine[] = []
  #waitingSize = 0
  /** Lines were dropped while they waited, so what came before does not connect any more. */
  #gap = false
  #filter: Filter = { search: '', stream: null, source: null, since: null }
  /** After a new connection: how often each line is already here. */
  #known: Map<string, number> | undefined
  #oldest = -Infinity
  #newest = -Infinity
  #listeners = new Set<() => void>()

  constructor(limits = LIMITS) {
    this.#limits = limits
  }

  get total() {
    return this.#kept.length
  }

  /** When the first of them was written, in milliseconds. */
  get oldest() {
    return this.#kept[0]?.at_ms
  }

  /** How many lines came during the pause. */
  get waiting() {
    return this.#waiting.length
  }

  add(lines: LogLine[]) {
    const fresh = this.#known ? lines.filter((line) => !this.#isKnown(line)) : lines
    if (fresh.length === 0) return
    for (const line of fresh) this.#newest = Math.max(this.#newest, line.at_ms)
    if (this.paused) {
      for (const line of fresh) this.#waiting.push(line)
      this.#waitingSize += sizeOf(fresh)
      const drop = this.#tooMany(this.#waiting, this.#waitingSize)
      if (drop > 0) {
        this.#waitingSize -= sizeOf(this.#waiting.splice(0, drop))
        this.dropped += drop
        this.#gap = true
      }
    } else {
      this.#keep(fresh)
    }
    this.#changed()
  }

  /** The view stands still, while new lines wait. */
  pause() {
    this.paused = true
    this.#changed()
  }

  resume() {
    this.paused = false
    const waiting = this.#waiting
    this.#waiting = []
    this.#waitingSize = 0
    if (this.#gap) this.#drop(this.#kept.length)
    this.#gap = false
    this.#keep(waiting)
    this.#changed()
  }

  /** Forgets all lines but not the filter, because the log comes again from further back. */
  restart() {
    this.#kept = []
    this.#keptSize = 0
    this.#waiting = []
    this.#waitingSize = 0
    this.#gap = false
    this.#known = undefined
    this.#oldest = -Infinity
    this.#newest = -Infinity
    this.shown = []
    this.shownDropped = 0
    this.dropped = 0
    this.paused = false
    this.sources = []
    this.#changed()
  }

  filter(filter: Filter) {
    this.#filter = { ...filter, search: filter.search.toLowerCase() }
    this.shown = this.#kept.filter((line) => this.#fits(line))
    this.shownDropped = 0
    this.#changed()
  }

  /** The server may now send lines again that are already here. */
  connectedAgain() {
    const all = [...this.#kept, ...this.#waiting]
    if (all.length === 0) return
    this.#known = new Map()
    for (const line of all) {
      const key = keyOf(line)
      this.#known.set(key, (this.#known.get(key) ?? 0) + 1)
    }
    if (this.dropped > 0)
      this.#oldest = all.reduce((at, line) => Math.min(at, line.at_ms), Infinity)
  }

  subscribe(listener: () => void) {
    this.#listeners.add(listener)
    return () => void this.#listeners.delete(listener)
  }

  #isKnown(line: LogLine) {
    if (line.at_ms < this.#oldest) return true
    const key = keyOf(line)
    const count = this.#known?.get(key) ?? 0
    if (count > 0) this.#known?.set(key, count - 1)
    // Sources are not in exact order. After a while, nothing old can follow.
    else if (line.at_ms > this.#newest + 5_000) this.#known = undefined
    return count > 0
  }

  #fits({ at_ms, text, stream, source }: LogLine) {
    const filter = this.#filter
    return (
      (filter.stream === null || stream === filter.stream) &&
      (filter.source === null || source === filter.source) &&
      (filter.since === null || at_ms >= filter.since) &&
      (filter.search === '' || text.toLowerCase().includes(filter.search))
    )
  }

  #keep(lines: LogLine[]) {
    for (const line of lines) {
      this.#kept.push(line)
      if (this.#fits(line)) this.shown.push(line)
      if (!this.sources.includes(line.source)) this.sources.push(line.source)
    }
    this.#keptSize += sizeOf(lines)
    this.#drop(this.#tooMany(this.#kept, this.#keptSize))
  }

  #drop(count: number) {
    if (count === 0) return
    const gone = this.#kept.splice(0, count)
    this.#keptSize -= sizeOf(gone)
    this.dropped += count
    const hidden = gone.filter((line) => this.#fits(line)).length
    this.shown.splice(0, hidden)
    this.shownDropped += hidden
  }

  /** How many to drop. A few more than needed, so that not every new line drops one. */
  #tooMany(lines: LogLine[], size: number) {
    const { most, characters } = this.#limits
    if (lines.length <= most && size <= characters) return 0
    let count = 0
    let left = size
    // The newest line stays, however long it is.
    while (
      count < lines.length - 1 &&
      (lines.length - count > most * 0.9 || left > characters * 0.9)
    ) {
      left -= lines[count]?.text.length ?? 0
      count += 1
    }
    return count
  }

  #changed() {
    this.version += 1
    for (const listener of this.#listeners) listener()
  }
}
