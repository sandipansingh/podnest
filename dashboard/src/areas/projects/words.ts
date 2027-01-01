import type { BinParent, Deploy, Service } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { ago, isRunning, statusOf } from '../deploys/words'

/** What visitors see now, and whether something new is on its way. */
export function stateOfApp(
  app: Pick<Service, 'stopped' | 'live_deploy_id'>,
  newest: Deploy | undefined,
): { word: string; look: Look } {
  const live = app.live_deploy_id && !app.stopped
  if (newest && isRunning(newest)) {
    return live ? { word: 'Live, building', look: 'building' } : statusOf(newest)
  }
  if (app.stopped) return { word: 'Stopped', look: 'asleep' }
  if (live) return { word: 'Live', look: 'live' }
  if (!newest) return { word: 'Not deployed', look: 'asleep' }
  return newest.state === 'failed' ? statusOf(newest) : { word: 'Not live', look: 'asleep' }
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
