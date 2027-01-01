/** The last day with access, as a date field has it. The end itself is the midnight after it. */
export function lastDay(ends_at: number | null | undefined): string {
  if (!ends_at) return ''
  // In the time zone of whoever looks, like every other time in the dashboard.
  const day = new Date(ends_at - 1)
  const two = (part: number) => String(part).padStart(2, '0')
  return `${day.getFullYear()}-${two(day.getMonth() + 1)}-${two(day.getDate())}`
}

/** What to save for a day of the form. Nothing means that the access has no end. */
export function endOf(day: string, before?: number | null): number | null {
  if (!day) return null
  // An end at another time of that day, from the API, stays as it is.
  if (before && lastDay(before) === day) return before
  const [year = 0, month = 1, date = 1] = day.split('-').map(Number)
  return new Date(year, month - 1, date + 1).getTime()
}

/** The last day in words, such as `9 Jan 2027`. */
export const dayInWords = (ends_at: number) =>
  new Date(ends_at - 1).toLocaleDateString('en-GB', { dateStyle: 'medium' })

export const endInWords = (ends_at: number, now: number) =>
  ends_at <= now ? 'Ended' : `Until ${dayInWords(ends_at)}`
