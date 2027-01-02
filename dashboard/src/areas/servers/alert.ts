import type { Alert } from '../../api/schema'

/** The groups of messages that Podnest sends. */
export const GROUPS = [
  { event: 'site.*', label: 'A site is down, or back' },
  {
    event: 'app.*',
    label:
      'An app keeps crashing, hangs, runs out of memory or processor time, takes too much disk space or has a new security hole, or is fine again',
  },
  {
    event: 'backup.*',
    label:
      'A backup failed, leaves something out, is suddenly much smaller or cannot be restored, or works again',
  },
  { event: 'deploy.*', label: 'A deploy failed or went back, or an image has a newer version' },
  {
    event: 'server.*',
    label:
      'A server does not answer, runs out of memory or processor time, or gets no certificates for Podnest itself, or is fine again, or was restarted',
  },
  { event: 'disk.*', label: 'A disk is almost full, or has space again' },
  { event: 'tunnel.*', label: 'The Cloudflare Tunnel is away, or back' },
  { event: 'cron.*', label: 'A scheduled job failed or did not run, or works again' },
  {
    event: 'domain.*',
    label:
      'A domain does not lead here, must be renewed, has no certificate or one that ends soon, or is fine again',
  },
] as const

/** A place gets this only if it is named: `*` and `deploy.*` are about what goes wrong. */
export const WORKED = 'deploy.live'

export type Choice = 'all' | 'some' | 'none'

export const choiceOf = (events: string[]): Choice =>
  events.includes('*') ? 'all' : events.length > 0 ? 'some' : 'none'

/** Each event to tick. Those that a script has set, such as `site.down`, are kept. */
export const eventsToTick = (saved: string[]): { event: string; label: string }[] => [
  ...GROUPS,
  ...saved
    .filter(
      (event) =>
        event !== '*' && event !== WORKED && !GROUPS.some((group) => group.event === event),
    )
    .map((event) => ({ event, label: event })),
]

export const eventsOf = (choice: Choice, ticked: string[]): string[] =>
  choice === 'all' ? ['*'] : choice === 'none' ? [] : ticked

/** One line about what a place gets. */
export function describeEvents(events: string[]): string {
  const worked = events.includes(WORKED)
  if (events.includes('*')) return `Gets everything${worked ? ', also when a deploy worked' : ''}`
  if (events.length === 0) return 'Paused, gets nothing'
  const labels = eventsToTick(events).filter(({ event }) => events.includes(event))
  const all = [...labels.map(({ label }) => label), ...(worked ? ['A deploy worked'] : [])]
  return `Gets: ${all.join('; ')}`
}

const RUNS_OUT: Record<string, [of: string, what: string]> = {
  'server.memory_high': ['A server', 'memory'],
  'server.cpu_high': ['A server', 'processor time'],
  'app.memory_high': ['An app', 'memory'],
  'app.cpu_high': ['An app', 'processor time'],
}

/** What is wrong, in words. `name` is the site or server. */
export function describeAlert(alert: Alert, name: string | undefined): string {
  const closed = alert.state === 'closed'
  if (alert.rule === 'site.down') return `${name ?? 'A site'} ${closed ? 'was' : 'is'} down`
  if (alert.rule === 'app.crashing') {
    return `${name ?? 'An app'} ${closed ? 'kept' : 'keeps'} crashing`
  }
  if (alert.rule === 'app.restarted') return `${name ?? 'An app'} hung and was restarted`
  if (alert.rule === 'app.unresponsive') {
    return `${name ?? 'An app'} ${closed ? 'did' : 'does'} not answer, and restarts ${closed ? 'did' : 'do'} not help`
  }
  if (alert.rule === 'app.disk_almost') return `${name ?? 'An app'} almost reached its disk space`
  if (alert.rule === 'app.disk_reached') {
    return `${name ?? 'An app'} ${closed ? 'used' : 'uses'} too much disk space`
  }
  const runsOut = RUNS_OUT[alert.rule]
  if (runsOut) return `${name ?? runsOut[0]} ${closed ? 'ran' : 'runs'} out of ${runsOut[1]}`
  // After a colon stands what it is about, such as the ID of a scheduled job. A backup has the
  // database inside a project there, which may be empty, and then the plan.
  const [rule, part] = alert.rule.split(/:(.*)/)
  if (rule === 'backup.failed' || rule === 'backup.shrunk') {
    // Without a service it is Podnest's own backup.
    const whole = name ?? (alert.service_id ? 'a service' : 'Podnest itself')
    const database = part?.split(':')[0]
    const what = database ? `${database} in ${whole}` : whole
    if (rule === 'backup.shrunk') {
      return `The backup of ${what} ${closed ? 'was' : 'is'} much smaller than usual`
    }
    return `The backup of ${what} ${closed ? 'failed' : 'fails'}`
  }
  if (rule === 'domain.away') {
    return closed ? `${part} did not lead here` : `${part} does not lead here as it should`
  }
  if (rule === 'domain.no_certificate') return `${part} ${closed ? 'had' : 'has'} no certificate`
  if (rule === 'domain.not_renewed') return `${part} ${closed ? 'got' : 'gets'} no new certificate`
  if (rule === 'domain.certificate_ending' || rule === 'domain.certificate_last_days') {
    return `A certificate${name ? ` of ${name}` : ''} ${closed ? 'almost ended' : 'ends soon'}`
  }
  if (rule === 'registration.ending' || rule === 'registration.last_days') {
    return `The domain ${part} ${closed ? 'almost ended' : 'must be renewed'}`
  }
  if (rule === 'cron.failed') {
    return `A scheduled job${name ? ` of ${name}` : ''} ${closed ? 'failed' : 'fails'}`
  }
  if (alert.rule === 'server.lost') {
    return `${name ?? 'A server'} ${closed ? 'did' : 'does'} not answer`
  }
  if (alert.rule === 'server.updates_wait') {
    return `Security updates for ${name ?? 'a server'} ${closed ? 'waited' : 'wait'} for days`
  }
  if (alert.rule === 'server.restart_waits') {
    return `${name ?? 'A server'} ${closed ? 'needed' : 'needs'} a restart`
  }
  if (alert.rule === 'server.dashboard_certificate') {
    return `The dashboard ${closed ? 'got' : 'gets'} no new certificate`
  }
  if (alert.rule === 'server.star_certificate') {
    return `The certificate of the apps domain ${closed ? 'was' : 'is'} not renewed`
  }
  if (alert.rule === 'server.apps_certificate') {
    return `Apps on ${name ?? 'a server'} ${closed ? 'got' : 'get'} no new certificate`
  }
  if (alert.rule === 'server.front_down') {
    return `Nobody ${closed ? 'could' : 'can'} open the sites on ${name ?? 'a server'}`
  }
  if (alert.rule === 'disk.full') {
    return `The disk of ${name ?? 'a server'} ${closed ? 'was' : 'is'} almost full`
  }
  if (alert.rule === 'tunnel.lost') return `The Cloudflare Tunnel ${closed ? 'was' : 'is'} away`
  return name ? `${alert.rule}: ${name}` : alert.rule
}

/** Such as `2 h 5 min`. */
export function duration(ms: number): string {
  const minutes = Math.floor(ms / 60_000)
  if (minutes < 1) return 'less than a minute'
  const parts = [
    [Math.floor(minutes / 1440), 'd'],
    [Math.floor(minutes / 60) % 24, 'h'],
    [minutes % 60, 'min'],
  ] as const
  return parts
    .filter(([count]) => count > 0)
    .slice(0, 2)
    .map(([count, unit]) => `${count} ${unit}`)
    .join(' ')
}
