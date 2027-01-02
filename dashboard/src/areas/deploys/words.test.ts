import { expect, test } from 'vitest'
import type { Deploy } from '../../api/schema'
import {
  ago,
  troubleOf,
  isHeld,
  isRunning,
  lasted,
  reasonOf,
  startedBy,
  statusOf,
  stepNow,
  stepsOf,
  summaryOf,
} from './words'

const deploy = (change: Partial<Deploy> = {}): Deploy => ({
  id: 'dep_1',
  service_id: 'svc_1',
  number: 1,
  state: 'ready',
  live: false,
  trigger: 'push',
  created_at: 1_000,
  ...change,
})

test('only the deploy that visitors see is called live', () => {
  expect(statusOf(deploy({ live: true }))).toEqual({ word: 'Live', look: 'live' })
  expect(statusOf(deploy())).toEqual({ word: 'Ready', look: 'asleep' })
  expect(statusOf(deploy({ state: 'failed' }))).toEqual({ word: 'Failed', look: 'failed' })
  expect(statusOf(deploy({ state: 'canceled' })).word).toBe('Stopped')
})

test('a newer version is held back after someone went back', () => {
  const app = { auto_deploy_paused_at: 5, live_deploy_id: 'dep_3' }
  expect(isHeld(deploy({ id: 'dep_4' }), app)).toBe(true)
  expect(isHeld(deploy({ id: 'dep_2' }), app)).toBe(false)
  expect(isHeld(deploy({ id: 'dep_4', state: 'failed' }), app)).toBe(false)
  expect(isHeld(deploy({ id: 'dep_4' }), { ...app, auto_deploy_paused_at: null })).toBe(false)
})

test('a deploy runs until it is ready, failed or stopped', () => {
  const running = (['queued', 'building', 'starting', 'checking'] as const).map((state) =>
    isRunning(deploy({ state })),
  )
  expect(running).toEqual([true, true, true, true])
  expect(isRunning(deploy({ state: 'failed' }))).toBe(false)
  expect(isRunning(deploy({ state: 'canceled' }))).toBe(false)
  expect(isRunning(deploy())).toBe(false)
})

test('the steps show what is done, what runs and what is still to come', () => {
  const places = (change: Partial<Deploy>) => stepsOf(deploy(change))?.map((step) => step.place)
  expect(places({ state: 'queued' })).toEqual(['now', 'next', 'next', 'next', 'next'])
  expect(places({ state: 'starting' })).toEqual(['done', 'done', 'now', 'next', 'next'])
  expect(places({ state: 'ready' })).toEqual(['done', 'done', 'done', 'done', 'done'])
})

test('a failed deploy shows the step at which it failed', () => {
  const failed = (failed_step: 'building' | 'checking') => deploy({ state: 'failed', failed_step })
  expect(stepsOf(failed('building'))?.map((step) => step.place)).toEqual([
    'done',
    'failed',
    'next',
    'next',
    'next',
  ])
  expect(troubleOf(failed('building'))).toBe('The build failed')
  expect(troubleOf(failed('checking'))).toBe('It did not answer')
  expect(troubleOf(deploy({ state: 'failed' }))).toBe('This deploy failed')
  expect(troubleOf(deploy())).toBeUndefined()
})

test('it says who or what started a deploy', () => {
  expect(startedBy(deploy(), 'Ada')).toBe('A push')
  expect(startedBy(deploy({ trigger: 'manual' }), 'Ada')).toBe('Ada')
  expect(startedBy(deploy({ trigger: 'manual' }))).toBe('A person')
  expect(startedBy(deploy({ trigger: 'schedule' }))).toBe('A schedule')
})

test('no step is guessed when the server does not tell it', () => {
  expect(stepsOf(deploy({ state: 'failed' }))).toBeUndefined()
  expect(stepsOf(deploy({ state: 'canceled' }))).toBeUndefined()
})

test('the summary is the first line of the commit, or how the deploy began', () => {
  expect(summaryOf(deploy({ commit_message: '\nFix cart\n\nLong text' }))).toBe('Fix cart')
  expect(summaryOf(deploy({ commit_message: '' }))).toBe('Started by a push')
  expect(summaryOf(deploy({ trigger: 'manual' }))).toBe('Started by a person')
})

test('how long a deploy took counts from its start, not from waiting', () => {
  const times = { created_at: 0, started_at: 10_000 }
  expect(lasted(deploy({ ...times, ready_at: 52_400 }), 0)).toBe('42 s')
  expect(lasted(deploy({ ...times, state: 'building' }), 135_000)).toBe('2 min 5 s')
  expect(lasted(deploy({ ...times, state: 'building' }), 5_000)).toBe('0 s')
  expect(lasted(deploy({ ...times, state: 'failed' }), 99_000)).toBeUndefined()
  expect(lasted(deploy({ state: 'queued' }), 99_000)).toBeUndefined()
})

test('a command that failed after going live is no error for visitors', () => {
  const reason = 'The command after going live failed with exit code 3. This version stays live.'
  const words = 'The command after going live failed'
  expect(troubleOf(deploy({ live: true, live_at: 5, reason }))).toBe(words)
  expect(troubleOf(deploy({ live_at: 5, reason }))).toBe(words)
})

test('times are told in plain words', () => {
  const minute = 60_000
  expect(ago(0, 20_000)).toBe('just now')
  expect(ago(5_000, 0)).toBe('just now')
  expect(ago(0, 4 * minute)).toBe('4 minutes ago')
  expect(ago(0, 60 * minute)).toBe('1 hour ago')
  expect(ago(0, 50 * 60 * minute)).toBe('2 days ago')
})

test('a deploy that visitors saw before is called replaced', () => {
  expect(statusOf(deploy({ live_at: 5 }))).toEqual({ word: 'Replaced', look: 'asleep' })
})

test('a running deploy says which step it is', () => {
  expect(stepNow(deploy({ state: 'building' }))).toBe('Step 2 of 5: Build')
  expect(stepNow(deploy())).toBeUndefined()
})

test('a waiting deploy says what it waits for', () => {
  const waits = deploy({ state: 'queued', waits_for: 'Waits for My Blog, deploy 2' })
  expect(stepNow(waits)).toBe('Waits for My Blog, deploy 2')
  // An older answer can still be on the page when it has started.
  expect(stepNow({ ...waits, state: 'building' })).toBe('Step 2 of 5: Build')
  expect(stepNow(deploy({ state: 'queued' }))).toBe('Step 1 of 5: Wait for its turn')
  const after = { ...waits, reason: 'It waits until "API" is live.' }
  expect(stepNow(after)).toBe('It waits until "API" is live')
})

test("the reason is apart from the app's own lines", () => {
  expect(reasonOf('It stopped. Its last lines:\nboom\n  at x')).toEqual({
    text: 'It stopped. Its last lines:',
    lines: 'boom\n  at x',
  })
  expect(reasonOf('It took\ntoo long.')).toEqual({ text: 'It took\ntoo long.' })
})

test('a version that Podnest went back from says so', () => {
  const why = '24 of 60 requests to this version ended in a server error.'
  const undone = { live_at: 5, reason: `${why} So Podnest went back to deploy #3.` }
  expect(statusOf(deploy(undone))).toEqual({ word: 'Undone', look: 'failed' })
  expect(troubleOf(deploy(undone))).toBe('Visitors got errors')
  // A person made it live again.
  expect(statusOf(deploy({ ...undone, live: true })).word).toBe('Live')
  expect(troubleOf(deploy({ ...undone, live: true }))).toBeUndefined()

  const stayed = { live_at: 5, reason: `${why} Podnest did not go back by itself, because of X.` }
  expect(troubleOf(deploy({ ...stayed, live: true }))).toBe('Visitors get errors')
  expect(statusOf(deploy(stayed)).word).toBe('Replaced')
  expect(troubleOf(deploy(stayed))).toBe('Visitors got errors')
})
