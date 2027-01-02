import type { TimelineItem } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { actionInWords } from '../history/words'
import { duration } from '../servers/alert'

export type Kind = 'deploy' | 'change' | 'alert'

export const kindOf = ({ deploy, alert }: TimelineItem): Kind =>
  deploy ? 'deploy' : alert ? 'alert' : 'change'

export function titleOf(item: TimelineItem): string {
  const { deploy, change, alert } = item
  if (deploy) {
    const name = `Deploy ${deploy.number}`
    if (deploy.live_at) return `${name} went live`
    if (deploy.state === 'failed') return `${name} failed`
    if (deploy.state === 'canceled') return `${name} was stopped`
    return deploy.state === 'ready' ? `${name} is ready, not live` : `${name} is on its way`
  }
  if (alert) return alertTitle(alert.rule, alert.closed_at != null)
  if (!change) return ''
  const { action, name, target_type } = change
  if (action === 'deploys.rollback' && name) return `Went back to deploy ${name}`
  if (action === 'services.change') return 'Settings changed'
  if (action === 'services.stop') return 'App stopped'
  if (action === 'services.start') return 'App started'
  if (target_type === 'service' && action.startsWith('services.')) {
    return actionInWords(action).replace(/^Service/, 'App')
  }
  return actionInWords(action)
}

function alertTitle(rule: string, over: boolean): string {
  // After a colon stands which one, such as a domain.
  const [now, before] = ALERTS[rule.split(':')[0] ?? rule] ?? []
  return (over ? before : now) ?? `Alert: ${rule}`
}

const ALERTS: Record<string, [now: string, before: string]> = {
  'site.down': ['The app is down', 'The app was down'],
  'app.crashing': ['The app keeps crashing', 'The app kept crashing'],
  'app.memory_high': ['The app runs out of memory', 'The app ran out of memory'],
  'app.cpu_high': ['The app runs out of processor time', 'The app ran out of processor time'],
  'backup.failed': ['Its backup fails', 'Its backup failed'],
  'cron.failed': ['A scheduled job fails', 'A scheduled job failed'],
  'domain.away': ['A domain does not lead here as it should', 'A domain did not lead here'],
  'domain.no_certificate': ['A domain has no certificate', 'A domain had no certificate'],
  'domain.not_renewed': ['A domain gets no new certificate', 'A domain got no new certificate'],
  'domain.certificate_ending': ['A certificate ends soon', 'A certificate almost ended'],
  'domain.certificate_last_days': ['A certificate ends in days', 'A certificate almost ended'],
  'registration.ending': ['A domain must be renewed soon', 'A domain almost ended'],
  'registration.last_days': ['A domain ends in days', 'A domain almost ended'],
  'server.lost': ['Its server does not answer', 'Its server did not answer'],
  'server.front_down': [
    'Nobody can open the sites on its server',
    'Nobody could open the sites on its server',
  ],
  'server.updates_wait': [
    'Security updates for its server wait for days',
    'Security updates for its server waited for days',
  ],
  'server.restart_waits': ['Its server needs a restart', 'Its server needed a restart'],
  'server.dashboard_certificate': [
    'The dashboard gets no new certificate',
    'The dashboard got no new certificate',
  ],
  'server.star_certificate': [
    'The certificate of the apps domain is not renewed',
    'The certificate of the apps domain was not renewed',
  ],
  'server.apps_certificate': [
    'Apps on its server get no new certificate',
    'Apps on its server got no new certificate',
  ],
  'server.memory_high': ['Its server runs out of memory', 'Its server ran out of memory'],
  'server.cpu_high': [
    'Its server runs out of processor time',
    'Its server ran out of processor time',
  ],
  'disk.full': ['The disk of its server is almost full', 'The disk of its server was almost full'],
}

/** Settings whose name in the API is not the word on the page. */
const FIELDS: Record<string, string> = {
  memory_mb: 'Memory',
  cpu_milli: 'Processor',
  health_path: 'Health check',
  health_timeout_seconds: 'Time for the health check',
  start_command: 'Start command',
  before_live_command: 'Command before it goes live',
  keep_git: 'Git folder in the build',
  before_live_minutes: 'Time for the command before it goes live',
  after_live_command: 'Command after it went live',
  build: 'Build method',
  build_on: 'Where it is built',
}

const WIDER: Record<string, string> = {
  environment: 'for the whole environment',
  project: 'for the whole project',
  team: 'for the whole team',
}

const capital = (text: string) => text.replace(/^./, (first) => first.toUpperCase())

/** Which one, or what of it. Never a value. */
export function detailOf({ at, deploy, change, alert }: TimelineItem): string | undefined {
  if (deploy) return deploy.commit_message?.trim().split('\n')[0] || undefined
  if (alert) return alert.closed_at ? `For ${duration(alert.closed_at - at)}` : 'Still open'
  if (!change || change.target_type === 'deploy') return undefined
  const { name, scope, fields } = change
  const words = fields.map((field) => {
    const last = field.replace(/^settings\./, '')
    return FIELDS[last] ?? last.replaceAll('_', ' ')
  })
  // The marks in the record of an env var, such as its version, say nothing to people.
  const parts = scope ? [name, WIDER[scope]] : [name, ...words]
  return capitalized(parts.filter(Boolean).join(', '), Boolean(name))
}

const capitalized = (text: string, isName: boolean) =>
  text === '' ? undefined : isName ? text : capital(text)

export function lookOf({ deploy, alert }: TimelineItem): Look {
  if (alert) return alert.closed_at ? 'asleep' : 'failed'
  if (!deploy) return 'asleep'
  if (deploy.state === 'failed') return 'failed'
  if (deploy.live) return 'live'
  return deploy.state === 'ready' || deploy.state === 'canceled' ? 'asleep' : 'building'
}

const SHORTLY = 60 * 60_000

/** For an alert about the app: the last thing within an hour before it that could be why. */
export function afterWhat(item: TimelineItem, items: TimelineItem[]): string | undefined {
  if (!item.alert || item.alert.about_server) return undefined
  const cause = items
    .filter(({ at, deploy, change }) => (deploy?.live_at || change) && at <= item.at)
    .toSorted((a, b) => b.at - a.at)[0]
  if (!cause || item.at - cause.at > SHORTLY) return undefined
  const long = duration(item.at - cause.at)
  return `${capital(long)} after: ${titleOf(cause)}`
}

export function byDay(items: TimelineItem[]): { day: string; items: TimelineItem[] }[] {
  const days: { day: string; items: TimelineItem[] }[] = []
  for (const item of items) {
    const day = new Date(item.at).toLocaleDateString(undefined, {
      weekday: 'long',
      day: 'numeric',
      month: 'long',
    })
    const last = days.at(-1)
    if (last?.day === day) last.items.push(item)
    else days.push({ day, items: [item] })
  }
  return days
}

/** The row in the list of a mark on the picture. */
export const rowOf = (id: string) => `timeline-${id}`
