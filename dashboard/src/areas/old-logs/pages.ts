import type { LogLine, OldLogLine, OldLogPage } from '../../api/schema'
import { clean } from '../logs/clean'

/** What stands in the column for the source: the version of an app, or a service of a project. */
const sourceOf = (line: OldLogLine, inProject: boolean) =>
  !inProject && line.deploy_number ? `Deploy ${line.deploy_number}` : line.source

/**
 * All pages that were read so far as one list, the oldest line first as in the live log.
 * `shownDropped` goes down with every older line, so that a row keeps its place on the screen.
 */
export function together(pages: OldLogPage[], inProject: boolean) {
  const shown: LogLine[] = pages
    .flatMap((page) => page.items)
    .toReversed()
    .map((line) => ({ ...line, text: clean(line.text), source: sourceOf(line, inProject) }))
  const sources = [...new Set(shown.map((line) => line.source))]
  return { shown, sources, shownDropped: -shown.length }
}

/** How far back all pages together looked. */
export function searchedTo(pages: OldLogPage[]): number | undefined {
  return pages.findLast((page) => typeof page.searched_to === 'number')?.searched_to ?? undefined
}

const HOUR = 60 * 60 * 1000

/** The choices for the time, by the hours they go back. */
export const TIMES: [value: string, text: string][] = [
  ['1', 'Last hour'],
  ['24', 'Last 24 hours'],
  ['72', 'Last 3 days'],
  ['168', 'Last 7 days'],
  ['own', 'Choose a time'],
]

/** The first and the last moment to look at. `from` and `to` are what a person typed. */
export function range(time: string | null, now: number, from: string, to: string) {
  if (time === null) return {}
  if (time !== 'own') return { from: now - Number(time) * HOUR }
  const [first, last] = [from, to].map((text) => new Date(text).getTime())
  return {
    ...(Number.isFinite(first) && { from: first }),
    // A field for a time knows only minutes, and the whole last one counts.
    ...(Number.isFinite(last) && { to: Number(last) + 59_999 }),
  }
}

/** Such as `12 MB`. */
export function size(bytes: number) {
  if (bytes < 1024 * 1024) return `${Math.ceil(bytes / 1024)} KB`
  return `${Math.round(bytes / 1024 / 1024)} MB`
}

export const daysText = (days: number) => (days === 1 ? '1 day' : `${days} days`)
