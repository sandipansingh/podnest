import type { AtRiskService } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { agoText } from '../backups/words'

const HOUR = 60 * 60 * 1000
/** With a plan for each week, a copy can be this old and all is well. */
const OLD = 8 * 24 * HOUR

export type Verdict = {
  word: string
  look: Look
  /** What would be gone. */
  lost: string
  /** What to do about it, if anything. */
  todo?: string
}

const has = (count: number, one: string, many: string) => (count === 1 ? one : many)

/** What a service would lose if its server was gone now. */
export function verdict(service: AtRiskService, now: number): Verdict {
  const { safe, same_server, planned, parts, folders, kind } = service
  const isApp = kind !== 'database'
  if (!safe) {
    if (parts.length > 0) {
      const names = parts.map(({ name }) => name).join(', ')
      return {
        word: 'Partly safe',
        look: 'building',
        lost: `All its files. Only ${has(parts.length, 'the database', 'the databases')} ${names} ${has(parts.length, 'has', 'have')} a copy on another machine.`,
        todo: 'Back up its files too.',
      }
    }
    if (isApp && folders.length > 0 && !same_server) {
      return {
        word: 'Look yourself',
        look: 'building',
        lost: `Podnest does not back up folders of the server: ${folders.join(', ')}.`,
        todo: 'If a program of yours copies them, all is well.',
      }
    }
    return {
      word: 'Not safe',
      look: 'failed',
      lost: same_server
        ? 'Everything. Its backups are on the same server.'
        : 'Everything. It has no good backup.',
      todo: same_server
        ? 'Add a place on another machine, and make a plan for it.'
        : 'Make a plan that keeps backups on another machine.',
    }
  }
  const lost = [
    `What changed since the copy made ${agoText(safe.made_at, now)}.`,
    ...(folders.length > 0 ? [`Also its server folders: ${folders.join(', ')}.`] : []),
  ].join(' ')
  if (!planned) {
    return {
      word: 'Gets old',
      look: 'building',
      lost,
      todo: 'No plan makes new copies on another machine.',
    }
  }
  if (now - safe.made_at > OLD) {
    return {
      word: 'Gets old',
      look: 'building',
      lost,
      todo: 'A plan is there, but made no good copy for a while.',
    }
  }
  return safe.checked
    ? { word: 'Safe', look: 'live', lost }
    : { word: 'Not checked', look: 'building', lost, todo: 'This copy was never tried out.' }
}

/** The line on top. */
export function summary(services: AtRiskService[], now: number): string {
  const bad = services.filter((one) => verdict(one, now).look === 'failed').length
  if (services.length === 0) return 'Nothing here has data of its own.'
  if (bad > 0) return `${bad} of ${services.length} would lose everything.`
  // Podnest cannot know about folders that only a program of theirs copies.
  return services.some(({ safe, parts }) => !safe && parts.length === 0)
    ? 'Podnest has no copy of some folders. Look at them yourself.'
    : 'Everything with data has a copy on another machine, or a part of it.'
}
