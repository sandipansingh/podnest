import type { QuietTime } from '../../api/schema'

export const DAYS = [
  'Monday',
  'Tuesday',
  'Wednesday',
  'Thursday',
  'Friday',
  'Saturday',
  'Sunday',
] as const

/** Such as `Monday, Wednesday, Friday to Sunday`. 1 is Monday. */
export function daysInWords(days: number[]): string {
  const sorted = [...days].sort((one, other) => one - other)
  if (sorted.length === DAYS.length) return 'Every day'
  const runs: number[][] = []
  for (const day of sorted) {
    const last = runs.at(-1)
    if (last?.at(-1) === day - 1) last.push(day)
    else runs.push([day])
  }
  const name = (day: number) => DAYS[day - 1]!
  // Two days are shorter without `to`.
  const words = runs.flatMap((run) =>
    run.length > 2 ? `${name(run[0]!)} to ${name(run.at(-1)!)}` : run.map(name),
  )
  return words.length === 2 ? words.join(' and ') : words.join(', ')
}

/** Whether it ends on the day after it began. */
export const endsNextDay = ({ from, until }: QuietTime) => until <= from

export function inWords(quiet: QuietTime): string {
  const { from, until } = quiet
  const days = daysInWords(quiet.days)
  if (until === '00:00') return `${days}, ${from === until ? 'all day' : `${from} to midnight`}`
  return `${days}, ${from} to ${until}${endsNextDay(quiet) ? ' on the next day' : ''}`
}

const two = (number: number) => String(number).padStart(2, '0')

/** A time as a field of the type `datetime-local` wants it, on the clock of this browser. */
export function localInput(at: number): string {
  const date = new Date(at)
  const day = [date.getFullYear(), two(date.getMonth() + 1), two(date.getDate())].join('-')
  return `${day}T${two(date.getHours())}:${two(date.getMinutes())}`
}

export function timeOf(input: string): number | undefined {
  const at = new Date(input).getTime()
  return Number.isNaN(at) ? undefined : at
}

/** The next 03:00, when few people visit a site. */
export function nextNight(now: number): number {
  const night = new Date(now)
  night.setHours(3, 0, 0, 0)
  if (night.getTime() <= now) night.setDate(night.getDate() + 1)
  return night.getTime()
}

export const ownZone = () => new Intl.DateTimeFormat().resolvedOptions().timeZone

export const moment = (at: number) =>
  new Date(at).toLocaleString(undefined, {
    weekday: 'long',
    day: 'numeric',
    month: 'long',
    hour: '2-digit',
    minute: '2-digit',
  })
