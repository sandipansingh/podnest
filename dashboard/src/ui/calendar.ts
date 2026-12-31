/** Days are texts such as `2026-12-31`, as date fields have them. No time zone can move them. */
const read = (day: string) => new Date(`${day}T00:00Z`)
const write = (date: Date) => date.toISOString().slice(0, 10)

export function plusDays(day: string, days: number): string {
  const date = read(day)
  date.setUTCDate(date.getUTCDate() + days)
  return write(date)
}

/** The same day of another month, or its last one if that month is shorter. */
export function plusMonths(day: string, months: number): string {
  const [first, date] = [read(`${day.slice(0, 8)}01`), read(day).getUTCDate()]
  first.setUTCMonth(first.getUTCMonth() + months + 1, 0)
  first.setUTCDate(Math.min(date, first.getUTCDate()))
  return write(first)
}

/** How many days ago the week began. Days of the week go from 1, Monday, to 7. */
const sinceStart = (day: string, start: number) => (read(day).getUTCDay() - start + 7) % 7

/** All days on the page of a month: whole weeks, so also some of its neighbours. */
export function monthOf(day: string, start: number): string[] {
  const first = `${day.slice(0, 8)}01`
  const last = plusDays(plusMonths(first, 1), -1)
  const days = []
  let next = plusDays(first, -sinceStart(first, start))
  while (next <= last || days.length % 7 !== 0) {
    days.push(next)
    next = plusDays(next, 1)
  }
  return days
}

/** Where a key leads, or nothing if it is not for the calendar. */
export function moved(day: string, key: string, start: number): string | undefined {
  if (key === 'ArrowLeft') return plusDays(day, -1)
  if (key === 'ArrowRight') return plusDays(day, 1)
  if (key === 'ArrowUp') return plusDays(day, -7)
  if (key === 'ArrowDown') return plusDays(day, 7)
  if (key === 'PageUp') return plusMonths(day, -1)
  if (key === 'PageDown') return plusMonths(day, 1)
  if (key === 'Home') return plusDays(day, -sinceStart(day, start))
  if (key === 'End') return plusDays(day, 6 - sinceStart(day, start))
  return undefined
}

export const inside = (day: string, min = '', max = '') =>
  (!min || day >= min) && (!max || day <= max)

/** Today, where the person is. */
export function today(): string {
  const now = new Date()
  return write(new Date(Date.UTC(now.getFullYear(), now.getMonth(), now.getDate())))
}

const words = (options: Intl.DateTimeFormatOptions) => {
  const format = new Intl.DateTimeFormat('en-GB', { ...options, timeZone: 'UTC' })
  return (day: string) => format.format(read(day))
}
export const shortDay = words({ day: 'numeric', month: 'short', year: 'numeric' })
export const longDay = words({ weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' })
export const monthName = words({ month: 'long', year: 'numeric' })
export const weekday = words({ weekday: 'short' })

/** The first day of the week where the person lives. Firefox cannot tell, then it is Monday. */
export function weekStart(): number {
  type Info = { firstDay: number }
  // TypeScript does not know it yet.
  const locale = new Intl.Locale(navigator.language) as object as {
    getWeekInfo?: () => Info
    weekInfo?: Info
  }
  return (locale.getWeekInfo?.() ?? locale.weekInfo)?.firstDay ?? 1
}
