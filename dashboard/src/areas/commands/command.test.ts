import { expect, test } from 'vitest'
import { type CommandRun, factsOf, isOpen, mayStop, silence } from './command'

const run: CommandRun = {
  id: 'cmd_1',
  command: 'npm run migrate',
  limit_minutes: 60,
  state: 'waiting',
  created_at: 1_000,
}

test('says what is known about a run', () => {
  expect(factsOf(run)).toBe('')
  expect(factsOf({ ...run, version: 4, started_at: 1_000, finished_at: 66_000 })).toBe(
    'Deploy 4 · 1 min 5 s',
  )
})

test('one that stops is not over, but cannot be stopped again', () => {
  const both = (state: CommandRun['state']) => {
    const now = { ...run, state }
    return [isOpen(now), mayStop(now)]
  }
  expect(both('running')).toEqual([true, true])
  expect(both('stopping')).toEqual([true, false])
  expect(both('stopped')).toEqual([false, false])
})

test('says why there is no output', () => {
  expect(silence(run)).toBe('It waits for its turn.')
  expect(silence({ ...run, state: 'running' })).toBe('It has written nothing yet.')
  expect(silence({ ...run, state: 'done' })).toBe('It wrote nothing.')
})
