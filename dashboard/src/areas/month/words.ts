import type { Month, MonthOfService, Outage } from '../../api/schema'
import { duration } from '../servers/alert'

/** Such as `99.98 %`, or why there is none. */
export function uptimeText({ uptime, checked_days }: MonthOfService): string {
  if (uptime == null) return 'Not measured'
  const days = checked_days === 1 ? '1 day' : `${checked_days} days`
  return checked_days >= 30 ? `${uptime} %` : `${uptime} % in ${days}`
}

export const deploysText = ({ deploys, failed_deploys }: MonthOfService): string =>
  failed_deploys > 0 ? `${deploys}, and ${failed_deploys} failed` : `${deploys}`

export function backupsText({ backups, failed_backups }: MonthOfService): string {
  if (backups + failed_backups === 0) return 'None'
  return failed_backups > 0 ? `${backups}, and ${failed_backups} failed` : `${backups}`
}

export const countText = (count: number | null | undefined): string =>
  count == null ? 'Not counted' : count.toLocaleString('en')

/** The sentence on top. It never calls something good that was not measured. */
export function summary({ services, outages, more_outages }: Month): string {
  const measured = services.filter(({ uptime }) => uptime != null).length
  const count = outages.length + more_outages
  const sum = (read: (one: MonthOfService) => number) =>
    services.reduce((all, one) => all + read(one), 0)
  const deploys = sum((one) => one.deploys)
  const backups = sum((one) => one.backups)
  return [
    measured === 0
      ? 'Uptime was not measured.'
      : count === 0
        ? 'There was no outage.'
        : `There ${count === 1 ? 'was 1 outage' : `were ${count} outages`}.`,
    `${deploys} new ${deploys === 1 ? 'version' : 'versions'} went live, and ${backups} ${backups === 1 ? 'backup was' : 'backups were'} made.`,
  ].join(' ')
}

export const outageText = ({ service_name, rule, from, until }: Outage): string => {
  const what = rule === 'site.down' ? 'did not answer' : 'kept crashing'
  return until == null
    ? `${service_name} ${rule === 'site.down' ? 'does not answer' : 'keeps crashing'} now`
    : `${service_name} ${what} for ${duration(until - from)}`
}

export const dayText = (at: number): string =>
  new Date(at).toLocaleDateString('en', { dateStyle: 'medium' })
