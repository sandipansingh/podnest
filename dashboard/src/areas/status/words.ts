import type { AppNow, PageState, PublicDay, PublicStatus } from '../../api/schema'
import type { Look } from '../../ui/Status'

const DAY = 24 * 60 * 60_000
const MINUTE = 60_000
/** From this part of the checks on, a day was bad and not only bumpy. */
const BAD = 0.05
/** A restart of Podnest leaves out a few checks, and that is not worth a word. */
const WHOLE = 0.9

export const nowWords: Record<AppNow, { look: Look; word: string }> = {
  up: { look: 'live', word: 'Works' },
  down: { look: 'failed', word: 'Down' },
  not_measured: { look: 'asleep', word: 'Not measured' },
  stopped: { look: 'asleep', word: 'Not running' },
}

/** The sentence on top. It never says more than what was measured. */
export function headline(status: Pick<PublicStatus, 'state' | 'apps'>): {
  look: Look
  text: string
} {
  const count = (state: AppNow) => status.apps.filter((app) => app.state === state).length
  // A name can be one or many, such as "Checkout and payments", so no "is" stands after it.
  const some = (number: number) => {
    const names = status.apps.filter((app) => app.state === 'down').map((app) => app.name)
    return number === 1 ? `Down: ${names[0]}` : `${number} parts are down`
  }
  const say: Record<PageState, () => { look: Look; text: string }> = {
    up: () => ({
      look: 'live',
      text:
        count('up') === status.apps.length
          ? 'Everything works'
          : 'Everything that is measured works',
    }),
    down: () => ({
      look: 'failed',
      text: status.apps.length === 1 ? some(1) : 'Everything is down',
    }),
    partly_down: () => ({ look: 'failed', text: some(count('down')) }),
    problem: () => ({ look: 'building', text: 'We are looking into a problem' }),
    work: () => ({ look: 'building', text: 'Planned work is going on' }),
    not_measured: () => ({
      look: 'asleep',
      text:
        count('up') > 0
          ? 'Some parts are not measured'
          : count('stopped') > 0 && count('stopped') === status.apps.length
            ? 'Nothing is running right now'
            : 'Not measured right now',
    }),
  }
  return say[status.state]()
}

export type Bar = {
  look: Look
  /** How much of the day was measured, from 0 to 1. The rest is a gap. */
  measured: number
  text: string
}

/** One day as a bar. `now` tells how much of today is over, and `down` that it goes on. */
export function barOf(day: PublicDay, now: number, down = false): Bar {
  if (down) {
    const { measured } = barOf(day, now)
    const so = day.failed > 0 ? `, about ${long(day.failed)} today` : ''
    return { look: 'failed', measured: Math.max(0.15, measured), text: `Down now${so}` }
  }
  if (day.checks === 0) return { look: 'asleep', measured: 0, text: 'Not measured' }
  // Sites are checked once a minute.
  const possible = Math.max(1, Math.min(DAY, now - day.at) / MINUTE)
  const part = Math.min(1, day.checks / possible)
  const measured = part >= WHOLE ? 1 : part
  const gap = measured < 1 ? `, measured for ${long(day.checks)}` : ''
  if (day.failed === 0) return { look: 'live', measured, text: `No problems${gap}` }
  const look = day.failed / day.checks >= BAD ? 'failed' : 'building'
  return { look, measured, text: `Down for about ${long(day.failed)}${gap}` }
}

/** `12 minutes` or `3 hours`. */
function long(minutes: number): string {
  const say = (count: number, unit: string) => `${count} ${unit}${count === 1 ? '' : 's'}`
  return minutes < 90 ? say(minutes, 'minute') : say(Math.round(minutes / 60), 'hour')
}

/** The server rounds down, so 100 means that not one check failed. */
export const percent = (uptime: number | null | undefined) =>
  uptime === null || uptime === undefined ? 'No numbers yet' : `${uptime}% uptime`

/** The days go from midnight to midnight UTC, so they are named like that everywhere. */
export const dayName = (at: number) =>
  new Date(at).toLocaleDateString('en', { day: 'numeric', month: 'short', timeZone: 'UTC' })

/** Full rows of pods, and never more than a phone has room for. */
export const podsInRow = (pods: number) =>
  pods <= 5 ? Math.max(1, pods) : pods <= 14 ? Math.ceil(pods / 2) : 7
