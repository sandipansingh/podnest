import type { Deploy, DeployState, Service } from '../../api/schema'
import type { Look } from '../../ui/Status'

export type { Look }

const STATES: Record<DeployState, { word: string; look: Look }> = {
  queued: { word: 'Waiting', look: 'asleep' },
  building: { word: 'Building', look: 'building' },
  starting: { word: 'Starting', look: 'building' },
  checking: { word: 'Checking', look: 'building' },
  ready: { word: 'Ready', look: 'asleep' },
  failed: { word: 'Failed', look: 'failed' },
  canceled: { word: 'Stopped', look: 'asleep' },
}

/** Podnest went back to the version before by itself. The server tells it only in the reason. */
const wasUndone = ({ reason }: Deploy) => reason?.includes('So Podnest went back to') ?? false

export const statusOf = (deploy: Deploy): { word: string; look: Look } =>
  deploy.live
    ? { word: 'Live', look: 'live' }
    : deploy.state === 'ready' && deploy.live_at
      ? wasUndone(deploy)
        ? { word: 'Undone', look: 'failed' }
        : { word: 'Replaced', look: 'asleep' }
      : STATES[deploy.state]

export const isRunning = ({ state }: Deploy) =>
  state !== 'ready' && state !== 'failed' && state !== 'canceled'

const STEPS: [DeployState, string][] = [
  ['queued', 'Wait for its turn'],
  ['building', 'Build'],
  ['starting', 'Start'],
  ['checking', 'Wait for an answer'],
  ['ready', 'Ready'],
]

export type Step = { title: string; place: 'done' | 'now' | 'failed' | 'next' }

/** Empty if it was stopped, or if the server does not say at which step it failed. */
export function stepsOf({ state, failed_step }: Deploy): Step[] | undefined {
  const failed = state === 'failed'
  const now = STEPS.findIndex(([name]) => name === (failed ? failed_step : state))
  if (now < 0) return undefined
  return STEPS.map(([, title], at) => ({
    title,
    place: at < now || state === 'ready' ? 'done' : at > now ? 'next' : failed ? 'failed' : 'now',
  }))
}

/** What a deploy waits for, if that is more than its turn in a moment. */
export const waitOf = ({ state, waits_for, reason }: Deploy): string | undefined =>
  state === 'queued' ? reason?.replace(/\.$/, '') || waits_for || undefined : undefined

/** The step of a deploy that still runs, such as `Step 2 of 5: Build`, or what it waits for. */
export function stepNow(deploy: Deploy): string | undefined {
  const wait = waitOf(deploy)
  if (wait) return wait
  const steps = stepsOf(deploy) ?? []
  const at = steps.findIndex(({ place }) => place === 'now')
  return at < 0 ? undefined : `Step ${at + 1} of ${steps.length}: ${steps[at]!.title}`
}

const LAST_LINES = 'Its last lines:\n'

/** What Podnest says about a failure, and what the app itself wrote. */
export function reasonOf(reason: string): { text: string; lines?: string } {
  const at = reason.indexOf(LAST_LINES)
  if (at < 0) return { text: reason }
  const start = at + LAST_LINES.length
  return { text: reason.slice(0, start - 1), lines: reason.slice(start) }
}

const FAILED: Partial<Record<DeployState, string>> = {
  queued: 'It failed before the build',
  building: 'The build failed',
  starting: 'It could not start',
  checking: 'It did not answer',
}

/** What Podnest writes then, see `after.rs`. The version stays live. */
const AFTER_FAILED = 'The command after going live failed'

/** What went wrong, in a few words: the step at which it failed, or errors once it was live. */
export function troubleOf(deploy: Deploy): string | undefined {
  const { state, failed_step, live, live_at } = deploy
  if (state === 'failed') return (failed_step && FAILED[failed_step]) ?? 'This deploy failed'
  if (state !== 'ready' || !live_at || !deploy.reason) return undefined
  if (deploy.reason.startsWith(AFTER_FAILED)) return 'The command after going live failed'
  if (!live) return 'Visitors got errors'
  // Somebody chose a version that was undone before.
  return wasUndone(deploy) ? undefined : 'Visitors get errors'
}

/** It is newer than what visitors see, and only waits because someone went back. IDs go up with time. */
export const isHeld = (
  { id, state, live }: Deploy,
  app: Pick<Service, 'auto_deploy_paused_at' | 'live_deploy_id'>,
) =>
  Boolean(app.auto_deploy_paused_at) &&
  state === 'ready' &&
  !live &&
  id > (app.live_deploy_id ?? '')

const STARTERS: Record<Deploy['trigger'], string> = {
  push: 'A push',
  manual: 'A person',
  rollback: 'Going back',
  api: 'The API',
  schedule: 'A schedule',
}

/** `person` is the name behind `actor_id`, if it is known. */
export const startedBy = ({ trigger }: Deploy, person?: string) =>
  trigger === 'manual' && person ? person : STARTERS[trigger]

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
