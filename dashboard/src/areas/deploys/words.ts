import type { Deploy, DeployState } from '../../api/schema'

export type Look = 'live' | 'building' | 'failed' | 'asleep'

const STATES: Record<DeployState, { word: string; look: Look }> = {
  queued: { word: 'Waiting', look: 'asleep' },
  building: { word: 'Building', look: 'building' },
  starting: { word: 'Starting', look: 'building' },
  checking: { word: 'Checking', look: 'building' },
  ready: { word: 'Ready', look: 'asleep' },
  failed: { word: 'Failed', look: 'failed' },
  canceled: { word: 'Stopped', look: 'asleep' },
}

export const statusOf = (deploy: Deploy): { word: string; look: Look } =>
  deploy.live ? { word: 'Live', look: 'live' } : STATES[deploy.state]

export const isRunning = ({ state }: Deploy) =>
  state !== 'ready' && state !== 'failed' && state !== 'canceled'

const STEPS: [DeployState, string][] = [
  ['queued', 'Wait for its turn'],
  ['building', 'Build'],
  ['starting', 'Start'],
  ['checking', 'Wait for an answer'],
  ['ready', 'Ready'],
]

export type Step = { title: string; place: 'done' | 'now' | 'next' }

/** Empty if the deploy failed or was stopped, because the API does not say at which step. */
export function stepsOf({ state }: Deploy): Step[] | undefined {
  const now = STEPS.findIndex(([name]) => name === state)
  if (now < 0) return undefined
  return STEPS.map(([, title], at) => ({
    title,
    place: at < now || state === 'ready' ? 'done' : at === now ? 'now' : 'next',
  }))
}

const BEGAN: Record<Deploy['trigger'], string> = {
  push: 'Started by a push',
  manual: 'Started by a person',
  rollback: 'Started by going back',
  api: 'Started over the API',
  schedule: 'Started by a schedule',
}

export const summaryOf = ({ commit_message, trigger }: Deploy) =>
  commit_message?.trim().split('\n')[0] || BEGAN[trigger]

/** Empty if the end is not known. */
export function lasted(deploy: Deploy, now: number): string | undefined {
  const { started_at, ready_at } = deploy
  const end = ready_at ?? (isRunning(deploy) ? now : undefined)
  if (!started_at || !end) return undefined
  const seconds = Math.max(0, Math.round((end - started_at) / 1000))
  return seconds < 60 ? `${seconds} s` : `${Math.floor(seconds / 60)} min ${seconds % 60} s`
}

const UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
  ['day', 24 * 60 * 60_000],
  ['hour', 60 * 60_000],
  ['minute', 60_000],
]
const words = new Intl.RelativeTimeFormat('en')

export function ago(at: number, now: number): string {
  for (const [unit, length] of UNITS) {
    if (now - at >= length) return words.format(-Math.floor((now - at) / length), unit)
  }
  return 'just now'
}
