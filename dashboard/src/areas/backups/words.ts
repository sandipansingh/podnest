import type { Backup, BackupPlan, BackupReason } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { time } from '../teams/parts'
import { when } from '../teams/when'
import type { Source } from './data'

export type Status = {
  word: string
  look: Look
  detail?: string | undefined
}

export const reasons: Record<BackupReason, string> = {
  schedule: 'On schedule',
  manual: 'By hand',
  before_deploy: 'Before a deploy',
  before_update: 'Before an update',
  before_restore: 'Before a restore',
  upload: 'From a file',
}

const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB']

export function sizeText(bytes: number): string {
  let size = bytes
  let unit = 0
  while (size >= 1000 && unit < units.length - 1) {
    size /= 1000
    unit += 1
  }
  return `${unit === 0 || size >= 10 ? Math.round(size) : size.toFixed(1)} ${units[unit]}`
}

type Keeps = Pick<
  BackupPlan,
  'keep_count' | 'keep_days' | 'keep_daily' | 'keep_weekly' | 'keep_monthly'
>

export function keepText(plan: Keeps): string {
  const times = [
    plan.keep_daily && `${plan.keep_daily} daily`,
    plan.keep_weekly && `${plan.keep_weekly} weekly`,
    plan.keep_monthly && `${plan.keep_monthly} monthly`,
  ].filter(Boolean)
  if (times.length > 0) return `Keeps ${times.join(', ').replace(/, ([^,]*)$/, ' and $1')}`
  const days = plan.keep_days && `${plan.keep_days} ${plan.keep_days === 1 ? 'day' : 'days'}`
  const count = plan.keep_count === 1 ? 'the newest backup' : `the newest ${plan.keep_count}`
  if (plan.keep_count && days) return `Keeps ${count}, for up to ${days}`
  if (plan.keep_count) return `Keeps ${count}`
  return days ? `Keeps ${days}` : 'Keeps every backup'
}

export function backupStatus({ state, error }: Backup): Status {
  switch (state) {
    case 'queued':
      return { word: 'Waiting', look: 'asleep' }
    case 'running':
      return { word: 'Running', look: 'building' }
    case 'done':
      return { word: 'Done', look: 'live' }
    case 'failed':
      return { word: 'Failed', look: 'failed', detail: error ?? undefined }
  }
}

type Task = Backup['check']

const isOpen = (task: Task) => task?.state === 'waiting' || task?.state === 'running'

/** Nothing for a backup that is not finished, because there is nothing to check. */
export function checkStatus(backup: Backup): Status | undefined {
  if (backup.state !== 'done') return undefined
  if (isOpen(backup.check)) return { word: 'Checking', look: 'building' }
  if (backup.verified_at && backup.verify_result) {
    return { word: 'Check failed', look: 'failed', detail: backup.verify_result }
  }
  if (backup.check?.state === 'failed') {
    const detail = backup.check.error ?? undefined
    return { word: 'Could not be checked', look: 'failed', detail }
  }
  if (backup.verified_at) return { word: 'Check passed', look: 'live' }
  return { word: 'Not checked yet', look: 'asleep' }
}

export function restoreStatus({ restore }: Backup): Status | undefined {
  if (isOpen(restore)) return { word: 'Restoring', look: 'building' }
  if (restore?.state === 'done') return { word: 'Restored', look: 'live' }
  if (restore?.state === 'failed') {
    return { word: 'Restore failed', look: 'failed', detail: restore.error ?? undefined }
  }
  return undefined
}

/** The one status of a row: what goes on now, or else the worst that is known. */
export function mainStatus(backup: Backup): Status {
  const all = [backupStatus(backup), checkStatus(backup), restoreStatus(backup)].filter(
    (one) => one !== undefined,
  )
  const newestFirst = all.toReversed()
  return (
    newestFirst.find(({ look }) => look === 'building') ??
    newestFirst.find(({ look }) => look === 'failed') ??
    checkStatus(backup) ??
    backupStatus(backup)
  )
}

/** Everything that went wrong, in the words of the program that said it. */
export const failures = (backup: Backup) =>
  [backupStatus(backup), checkStatus(backup), restoreStatus(backup)].flatMap((status) =>
    status?.detail ? [{ word: status.word, detail: status.detail }] : [],
  )

/** When the next backup starts, such as `in 5 hours`. */
export const nextText = (at: number, now: number) => (at <= now ? 'now' : when(at, now))

/** The plan that runs next. */
export const nextPlan = (plans: BackupPlan[]) =>
  plans
    .filter(({ enabled, next_run_at }) => enabled && next_run_at)
    .toSorted((a, b) => (a.next_run_at ?? 0) - (b.next_run_at ?? 0))[0]

/** The check of a new backup starts by itself, a moment after the backup is done. */
const CHECK_COMES = 5 * 60_000

export const hasOpenWork = (backups: Backup[], now = Date.now()) =>
  backups.some(
    ({ state, check, restore, created_at }) =>
      state === 'queued' ||
      state === 'running' ||
      (state === 'done' && !check && now - created_at < CHECK_COMES) ||
      isOpen(check) ||
      isOpen(restore),
  )

/** The answer to a restore that worked. The status of the backup itself is about its check. */
export function restoredText({ restore }: Backup): string | undefined {
  if (restore?.state !== 'done') return undefined
  return restore.finished_at ? `Restored on ${time(restore.finished_at)}` : 'Restored'
}

/** Why a backup cannot be restored now. */
export function restoreProblem(backup: Backup): string | undefined {
  if (backup.state !== 'done') return 'Only a finished backup can be restored.'
  if (isOpen(backup.restore)) return 'It is being restored now.'
  return undefined
}

/** Whether it can be stopped. The copy from before a restore or an update is a part of that work. */
export const canBeStopped = ({ state, reason }: Pick<Backup, 'state' | 'reason'>) =>
  (state === 'queued' || state === 'running') &&
  (reason === 'schedule' || reason === 'manual' || reason === 'before_deploy')

/** What happens if it is stopped. */
export function stopLines(
  { reason }: Pick<Backup, 'reason'>,
  source: Pick<Source, 'name' | 'kind' | 'part'> | undefined,
): string[] {
  const offline = source && !source.part && !['database', 'podnest'].includes(source.kind)
  return [
    'What was copied so far is removed. Older backups stay.',
    ...(offline ? [`If ${source.name} is offline for it, it runs again after a few seconds.`] : []),
    ...(reason === 'before_deploy'
      ? ['The deploy that waits for it fails, and the live version stays.']
      : []),
  ]
}

/** Whether a check of this backup can start now. It needs what the backup was made from. */
export const canBeChecked = (backup: Backup, service: Pick<Source, 'name'> | undefined) =>
  backup.state === 'done' && !isOpen(backup.check) && service !== undefined

/** What else is in the same database server, and in no backup. Nothing if that is not known. */
export function leftOutText(names: string[] | null | undefined): string | undefined {
  if (!names?.length) return undefined
  return `Not in it: ${names.join(', ').replace(/, ([^,]*)$/, ' and $1')}. Podnest copies only the database that it made.`
}

/** What to do about a backup that failed its check. */
export function checkWarning(backup: Backup): string | undefined {
  if (backup.state !== 'done' || !backup.verified_at || !backup.verify_result) return undefined
  return 'Do not rely on this backup, because it could not be restored in a test. Make a new one.'
}

type Place = { locale?: string; timeZone?: string }

export function timeText(at: number, { locale, timeZone }: Place = {}): string {
  return new Date(at).toLocaleString(locale, {
    day: 'numeric',
    month: 'long',
    year: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    timeZoneName: 'short',
    timeZone,
  })
}

export function agoText(at: number, now: number): string {
  const minutes = Math.max(0, Math.floor((now - at) / 60_000))
  if (minutes < 1) return 'less than a minute ago'
  const [count, unit] =
    minutes < 60
      ? [minutes, 'minute']
      : minutes < 48 * 60
        ? [Math.floor(minutes / 60), 'hour']
        : [Math.floor(minutes / 60 / 24), 'day']
  return `${count} ${unit}${count === 1 ? '' : 's'} ago`
}

/** What is known about whether a backup works, for the question before a restore. */
export function checkLines({ verified_at, verify_result }: Backup): string[] {
  if (!verified_at) return ['This backup was not checked yet, so it may not work.']
  return verify_result ? [`The automatic check of this backup failed: ${verify_result}`] : []
}

const ACCOUNTS =
  'The accounts of the database and their passwords stay as they are now. If one is no longer there, ' +
  'PostgreSQL gets it back without a password, and the others do not get it back.'

/** The question before a restore. It names what is replaced, by which backup, and what is lost. */
export function restoreWarning(
  backup: Backup,
  { name, kind, part }: Pick<Source, 'name' | 'kind' | 'part'>,
  now: number,
  /** The data of now is saved first. */
  copy: boolean,
  place?: Place,
): { title: string; lines: string[] } {
  const database = kind === 'database' || Boolean(part)
  const sent = backup.reason === 'upload'
  const from = sent
    ? `the data in the file that was sent on ${timeText(backup.created_at, place)}`
    : `the backup from ${timeText(backup.created_at, place)}, ${agoText(backup.created_at, now)}`
  const lines = [
    `${database ? `All data in ${name} is` : `All files in the volumes of ${name} are`} replaced with ${from}.`,
    ...(copy
      ? [
          sent
            ? `Nothing of what is in ${name} now stays in it.`
            : `Everything that was added or changed since then is no longer in ${name}.`,
          'The data of now is saved first, as a backup that is kept for 7 days.',
        ]
      : [
          sent
            ? `Everything that is in ${name} now is lost for good.`
            : 'Everything that was added or changed since then is lost for good.',
        ]),
    ...(database ? [] : [`${name} is offline until its files are back.`]),
    ...(part
      ? [
          `The rest of the project keeps running. Apps that use ${part} may fail for a moment.`,
          ACCOUNTS,
        ]
      : []),
    ...checkLines(backup),
  ]
  return { title: `Restore the ${database ? 'database' : 'files of'} ${name}?`, lines }
}
