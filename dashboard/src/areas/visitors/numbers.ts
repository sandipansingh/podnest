import type { VisitorDay } from '../../api/schema'

export const number = (count: number) => count.toLocaleString('en')

/** Visitors cannot be added up over days, because the same person counts again each day. */
export function totals(days: VisitorDay[]) {
  const sum = (key: 'views' | 'requests' | 'errors') => days.reduce((all, day) => all + day[key], 0)
  const visitors = days.reduce((all, day) => all + day.visitors, 0)
  return {
    visitorsADay: days.length ? Math.round(visitors / days.length) : 0,
    views: sum('views'),
    requests: sum('requests'),
    errors: sum('errors'),
  }
}

/** The days are from midnight to midnight UTC, so they are also shown in UTC. */
export const dayName = (at: number) =>
  new Date(at).toLocaleDateString('en', { day: 'numeric', month: 'short', timeZone: 'UTC' })

const countries = new Intl.DisplayNames('en', { type: 'region', fallback: 'code' })
export const countryName = (code: string) =>
  /^[A-Z]{2}$/.test(code) ? (countries.of(code) ?? code) : code
