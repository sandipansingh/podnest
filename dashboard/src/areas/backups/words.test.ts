import { expect, test } from 'vitest'
import type { Backup, BackupPlan, Service } from '../../api/schema'
import {
  backupStatus,
  canBeChecked,
  canBeStopped,
  checkStatus,
  checkWarning,
  failures,
  hasOpenWork,
  keepText,
  leftOutText,
  mainStatus,
  nextPlan,
  nextText,
  restoreProblem,
  restoreStatus,
  restoredText,
  restoreWarning,
  sizeText,
  stopLines,
} from './words'

const at = Date.UTC(2026, 11, 31, 3, 0)
const place = { locale: 'en-GB', timeZone: 'UTC' }
const backup: Backup = {
  id: 'bkp_1',
  created_at: at,
  service_id: 'svc_1',
  store_id: 'sto_1',
  state: 'done',
  reason: 'schedule',
}
const service = { id: 'svc_1', name: 'shop-db', kind: 'database' } as Service

test('sizes are short', () => {
  expect(sizeText(0)).toBe('0 B')
  expect(sizeText(999)).toBe('999 B')
  expect(sizeText(1_500_000)).toBe('1.5 MB')
  expect(sizeText(12_345_678_901)).toBe('12 GB')
})

test('limits read as a sentence', () => {
  expect(keepText({})).toBe('Keeps every backup')
  expect(keepText({ keep_count: 1 })).toBe('Keeps the newest backup')
  expect(keepText({ keep_count: 7 })).toBe('Keeps the newest 7')
  expect(keepText({ keep_daily: 7, keep_weekly: 4, keep_monthly: 1 })).toBe(
    'Keeps 7 daily, 4 weekly and 1 monthly',
  )
  expect(keepText({ keep_weekly: 4 })).toBe('Keeps 4 weekly')
  expect(keepText({ keep_days: 30 })).toBe('Keeps 30 days')
  expect(keepText({ keep_count: 7, keep_days: 1 })).toBe('Keeps the newest 7, for up to 1 day')
})

test('a backup names what it leaves out', () => {
  expect(leftOutText(undefined)).toBeUndefined()
  expect(leftOutText([])).toBeUndefined()
  expect(leftOutText(['the database reports', 'the user reader'])).toBe(
    'Not in it: the database reports and the user reader. Podnest copies only the database that it made.',
  )
})

test('a failed backup says why', () => {
  expect(backupStatus({ ...backup, state: 'failed', error: 'The disk is full.' })).toEqual({
    word: 'Failed',
    look: 'failed',
    detail: 'The disk is full.',
  })
  expect(backupStatus(backup)).toEqual({ word: 'Done', look: 'live' })
})

test('the result of the automatic check is never better than it is', () => {
  const task = (state: 'waiting' | 'running' | 'done' | 'failed' | 'canceled', error?: string) => ({
    state,
    error,
  })
  const good = { ...backup, verified_at: at }
  const bad = { ...good, verify_result: 'A table is missing.' }
  expect(checkStatus(backup)?.word).toBe('Not checked yet')
  expect(checkStatus(good)?.word).toBe('Check passed')
  expect(checkStatus(bad)).toEqual({
    word: 'Check failed',
    look: 'failed',
    detail: 'A table is missing.',
  })
  expect(checkStatus({ ...good, check: task('running') })?.word).toBe('Checking')
  expect(checkStatus({ ...good, check: task('failed', 'No space.') })).toEqual({
    word: 'Could not be checked',
    look: 'failed',
    detail: 'No space.',
  })
  expect(checkStatus({ ...backup, state: 'running' })).toBeUndefined()
  expect(checkStatus({ ...backup, state: 'failed' })).toBeUndefined()
})

test('only a finished backup with its database can be checked, once at a time', () => {
  expect(canBeChecked(backup, service)).toBe(true)
  expect(canBeChecked({ ...backup, verified_at: at, verify_result: 'Bad.' }, service)).toBe(true)
  expect(canBeChecked({ ...backup, check: { state: 'failed' } }, service)).toBe(true)
  expect(canBeChecked({ ...backup, check: { state: 'waiting' } }, service)).toBe(false)
  expect(canBeChecked({ ...backup, state: 'running' }, service)).toBe(false)
  expect(canBeChecked(backup, undefined)).toBe(false)
})

test('only a backup that failed its check gets a warning', () => {
  expect(checkWarning({ ...backup, verified_at: at, verify_result: 'Bad.' })).toContain(
    'Do not rely on this backup',
  )
  expect(checkWarning({ ...backup, verified_at: at })).toBeUndefined()
  expect(
    checkWarning({ ...backup, check: { state: 'failed', error: 'No space.' } }),
  ).toBeUndefined()
})

test('a restore shows until it is known how it ended', () => {
  expect(restoreStatus(backup)).toBeUndefined()
  expect(restoreStatus({ ...backup, restore: { state: 'waiting' } })?.word).toBe('Restoring')
  expect(restoreStatus({ ...backup, restore: { state: 'done' } })?.word).toBe('Restored')
  expect(restoreStatus({ ...backup, restore: { state: 'failed', error: 'Stopped.' } })).toEqual({
    word: 'Restore failed',
    look: 'failed',
    detail: 'Stopped.',
  })
})

test('the list is asked again only while something is going on', () => {
  expect(hasOpenWork([backup])).toBe(false)
  expect(hasOpenWork([backup, { ...backup, state: 'queued' }])).toBe(true)
  expect(hasOpenWork([{ ...backup, check: { state: 'running' } }])).toBe(true)
  expect(hasOpenWork([{ ...backup, restore: { state: 'waiting' } }])).toBe(true)
  expect(hasOpenWork([{ ...backup, restore: { state: 'failed' } }])).toBe(false)
  // Its check is not there yet.
  const fresh = { ...backup, check: null }
  expect(hasOpenWork([fresh], fresh.created_at + 10_000)).toBe(true)
  expect(hasOpenWork([fresh], fresh.created_at + 10 * 60_000)).toBe(false)
})

test('only a finished backup that is not being restored can be restored', () => {
  expect(restoreProblem(backup)).toBeUndefined()
  expect(restoreProblem({ ...backup, state: 'running' })).toBeDefined()
  expect(restoreProblem({ ...backup, state: 'failed' })).toBeDefined()
  expect(restoreProblem({ ...backup, restore: { state: 'running' } })).toBeDefined()
  expect(restoreProblem({ ...backup, restore: { state: 'failed' } })).toBeUndefined()
  // It can go into another service.
  expect(restoreProblem({ ...backup, service_id: null })).toBeUndefined()
})

test('the question before a restore names the database, the time and what is lost', () => {
  const now = at + 5 * 60 * 60 * 1000
  const warning = restoreWarning({ ...backup, verified_at: at }, service, now, true, place)
  expect(warning.title).toBe('Restore the database shop-db?')
  expect(warning.lines).toEqual([
    'All data in shop-db is replaced with the backup from 31 December 2026 at 03:00 UTC, 5 hours ago.',
    'Everything that was added or changed since then is no longer in shop-db.',
    'The data of now is saved first, as a backup that is kept for 7 days.',
  ])
  const without = restoreWarning(backup, service, now, false, place).lines
  expect(without).toContain('Everything that was added or changed since then is lost for good.')
  expect(without.join()).not.toContain('saved first')
})

test('the question warns about a backup that is not known to work', () => {
  const lines = (changes: Partial<Backup>) =>
    restoreWarning({ ...backup, ...changes }, service, at, true, place).lines
  expect(lines({})).toContain('This backup was not checked yet, so it may not work.')
  expect(lines({ verified_at: at, verify_result: 'A table is missing.' })).toContain(
    'The automatic check of this backup failed: A table is missing.',
  )
})

test('the question before a file replaces a database does not speak of a time', () => {
  const sent = { ...backup, reason: 'upload' as const, verified_at: at }
  expect(restoreWarning(sent, service, at, true, place).lines).toEqual([
    'All data in shop-db is replaced with the data in the file that was sent on 31 December 2026 at 03:00 UTC.',
    'Nothing of what is in shop-db now stays in it.',
    'The data of now is saved first, as a backup that is kept for 7 days.',
  ])
  expect(restoreWarning(sent, service, at, false, place).lines).toContain(
    'Everything that is in shop-db now is lost for good.',
  )
})

test('an app loses its files, not a database, and is offline meanwhile', () => {
  const app = { ...service, name: 'blog', kind: 'app' } as Service
  const warning = restoreWarning(backup, app, at, true, place)
  expect(warning.title).toBe('Restore the files of blog?')
  expect(warning.lines[0]).toMatch(/^All files in the volumes of blog are replaced with/)
  expect(warning.lines).toContain('blog is offline until its files are back.')
})

test('a database inside a project is restored while the rest runs', () => {
  const db = { name: 'db in shop', kind: 'compose', part: 'db' } as const
  const { title, lines } = restoreWarning(backup, db, at, true, place)
  expect(title).toBe('Restore the database db in shop?')
  expect(lines[0]).toMatch(/^All data in db in shop is replaced with/)
  expect(lines.join()).not.toContain('offline')
  expect(lines).toContain(
    'The rest of the project keeps running. Apps that use db may fail for a moment.',
  )
})

test('a row shows what goes on now, and otherwise the worst that is known', () => {
  const good = { ...backup, verified_at: at }
  const bad = { ...good, verify_result: 'A table is missing.' }
  expect(mainStatus({ ...backup, state: 'running' }).word).toBe('Running')
  expect(mainStatus({ ...backup, state: 'failed' }).word).toBe('Failed')
  expect(mainStatus(backup).word).toBe('Not checked yet')
  expect(mainStatus(good).word).toBe('Check passed')
  expect(mainStatus({ ...good, restore: { state: 'done' } }).word).toBe('Check passed')
  expect(mainStatus({ ...bad, restore: { state: 'done' } }).word).toBe('Check failed')
  expect(mainStatus({ ...bad, restore: { state: 'running' } }).word).toBe('Restoring')
  const both = { ...bad, restore: { state: 'failed' as const, error: 'No answer.' } }
  expect(mainStatus(both).word).toBe('Restore failed')
  expect(failures(both).map(({ detail }) => detail)).toEqual(['A table is missing.', 'No answer.'])
})

test('a restore that worked says when, and one that did not says nothing here', () => {
  expect(restoredText({ ...backup, restore: { state: 'done', finished_at: at } })).toMatch(
    /^Restored on .*2026/,
  )
  expect(restoredText({ ...backup, restore: { state: 'done' } })).toBe('Restored')
  expect(restoredText({ ...backup, restore: { state: 'failed' } })).toBeUndefined()
  expect(restoredText(backup)).toBeUndefined()
})

test('the next backup is the first of the plans that are on', () => {
  const plan = (id: string, next_run_at: number | null, enabled = true) =>
    ({ id, next_run_at, enabled }) as BackupPlan
  const plans = [
    plan('late', at + 2),
    plan('off', at, false),
    plan('none', null),
    plan('soon', at + 1),
  ]
  expect(nextPlan(plans)?.id).toBe('soon')
  expect(nextPlan([])).toBeUndefined()
  expect(nextText(at + 5 * 3_600_000, at)).toBe('in 5 hours')
  expect(nextText(at, at)).toBe('now')
})

test('only a backup of its own that is not over can be stopped', () => {
  expect(canBeStopped({ state: 'queued', reason: 'schedule' })).toBe(true)
  expect(canBeStopped({ state: 'running', reason: 'manual' })).toBe(true)
  expect(canBeStopped({ state: 'done', reason: 'manual' })).toBe(false)
  expect(canBeStopped({ state: 'running', reason: 'before_restore' })).toBe(false)
  expect(canBeStopped({ state: 'running', reason: 'upload' })).toBe(false)
})

test('the question before a stop says what happens to the app and the deploy', () => {
  const app = { name: 'blog', kind: 'app' } as const
  expect(stopLines({ reason: 'manual' }, service)).toHaveLength(1)
  expect(stopLines({ reason: 'manual' }, { ...app, kind: 'compose', part: 'db' })).toHaveLength(1)
  expect(stopLines({ reason: 'manual' }, app)[1]).toContain('blog is offline')
  expect(stopLines({ reason: 'before_deploy' }, service)[1]).toContain('the live version stays')
})
