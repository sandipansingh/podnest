const UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
  ['year', 365 * 24 * 60 * 60_000],
  ['month', 30 * 24 * 60 * 60_000],
  ['day', 24 * 60 * 60_000],
  ['hour', 60 * 60_000],
  ['minute', 60_000],
]
const words = new Intl.RelativeTimeFormat('en')

/** `3 hours ago`, or `in 3 months`. */
export function when(at: number, now: number): string {
  const away = Math.abs(at - now)
  const future = at > now
  for (const [unit, length] of UNITS) {
    // A time ahead is rounded, so that a week that has just begun is not called 6 days.
    const count = future ? Math.round(away / length) : Math.floor(away / length)
    if (away >= length || (future && unit === 'minute')) {
      return words.format(future ? Math.max(1, count) : -count, unit)
    }
  }
  return 'just now'
}
