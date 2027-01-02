import type { BinParent, Deploy, Service } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { ago, isRunning, statusOf } from '../deploys/words'

type Seen = Pick<Service, 'stopped' | 'live_deploy_id' | 'crashing' | 'server_lost'>

/** What keeps visitors from a version that is live. Its deploy went well, so that one does not say it. */
export function troubleOf(live: boolean, of: Pick<Seen, 'crashing' | 'server_lost'>) {
  if (!live) return undefined
  // Nobody knows how an app on a lost server is.
  if (of.server_lost) return { word: 'Server does not answer', look: 'failed' } as const
  return of.crashing ? ({ word: 'Crashing', look: 'failed' } as const) : undefined
}

/** What visitors see now, and whether something new is on its way. */
export function stateOfApp(app: Seen, newest: Deploy | undefined): { word: string; look: Look } {
  const live = Boolean(app.live_deploy_id) && !app.stopped
  const trouble = troubleOf(live, app)
  if (app.server_lost && trouble) return trouble
  if (newest && isRunning(newest)) {
    return live ? { word: 'Live, building', look: 'building' } : statusOf(newest)
  }
  if (app.stopped) return { word: 'Stopped', look: 'asleep' }
  if (trouble) return trouble
  if (live) return { word: 'Live', look: 'live' }
  if (!newest) return { word: 'Not deployed', look: 'asleep' }
  return newest.state === 'failed' ? statusOf(newest) : { word: 'Not live', look: 'asleep' }
}

/** All apps of a project in one word. What needs a look comes first. */
export function stateOfAll(apps: Seen[]): { word: string; look: Look } {
  const many = (some: Seen[], word: string) =>
    some.length === apps.length ? word : `${some.length} of ${apps.length} ${word.toLowerCase()}`
  const runs = apps.filter((app) => app.live_deploy_id && !app.stopped)
  const broken = runs.filter((app) => troubleOf(true, app))
  if (broken.length > 0) return { word: many(broken, 'Not answering'), look: 'failed' }
  if (runs.length === 0) {
    const stopped = apps.every((app) => app.stopped)
    return { word: stopped ? 'Stopped' : 'Not live', look: 'asleep' }
  }
  return { word: many(runs, 'Live'), look: runs.length === apps.length ? 'live' : 'asleep' }
}

const UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
  ['day', 24 * 60 * 60_000],
  ['hour', 60 * 60_000],
  ['minute', 60_000],
]
const words = new Intl.RelativeTimeFormat('en')

/** Such as `2 days ago` or `in 6 days`. */
export function fromNow(at: number, now: number): string {
  if (at <= now) return ago(at, now)
  for (const [unit, length] of UNITS) {
    if (at - now >= length) return words.format(Math.floor((at - now) / length), unit)
  }
  return 'in less than a minute'
}

/** Such as `3 apps, 1 database`. */
export function countOf(services: Pick<Service, 'kind'>[]): string {
  const databases = services.filter(({ kind }) => kind === 'database').length
  const apps = services.length - databases
  const count = (many: number, one: string) => `${many} ${one}${many === 1 ? '' : 's'}`
  const parts = [apps > 0 && count(apps, 'app'), databases > 0 && count(databases, 'database')]
  return parts.filter(Boolean).join(', ') || 'Empty'
}

const IN_BIN: Record<string, string> = {
  project: 'project',
  environment: 'environment',
  service: 'app or database',
}

/** Why something in the bin cannot come back yet. */
export function waitsFor({ kind, name }: BinParent) {
  const what = [IN_BIN[kind] ?? kind, name].filter(Boolean).join(' ')
  return `Can come back after its ${what}, which is in the bin too.`
}
