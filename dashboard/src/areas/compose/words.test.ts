import { expect, test } from 'vitest'
import type { ComposeService } from '../../api/schema'
import { partOf } from './words'

const part = (change: Partial<ComposeService>): ComposeService => ({
  name: 'web',
  state: 'running',
  restarts: 0,
  ...change,
})

test('the state of a service in words', () => {
  expect(partOf(part({}))).toEqual({ word: 'Running', look: 'live' })
  expect(partOf(part({ state: 'finished', exit_code: 0 })).word).toBe('Finished')
  expect(partOf(part({ state: 'failed', exit_code: 3 }))).toEqual({
    word: 'Ended with exit code 3',
    look: 'failed',
  })
  expect(partOf(part({ state: 'restarting', restarts: 1 })).word).toBe(
    'Crashed 1 time, starting again',
  )
  expect(partOf(part({ restarts: 4 })).word).toBe('Running, crashed 4 times before')
})
