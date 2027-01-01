import { expect, test } from 'vitest'
import type { ComposeService, Deploy, Service } from '../../api/schema'
import { partOf, stateOf } from './words'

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
  expect(partOf(part({ state: 'restarting', restarts: 1 })).word).toBe('Crashed 1 time')
  expect(partOf(part({ restarts: 4 })).word).toBe('Running, crashed 4 times before')
})

test('the state of the whole project in words', () => {
  const service = (live: boolean, stopped = false) =>
    ({ live_deploy_id: live ? 'dep_1' : null, settings: { stopped } }) as unknown as Service
  const deploy = (state: Deploy['state']) => ({ state }) as Deploy
  const word = (...all: Parameters<typeof stateOf>) => stateOf(...all).word
  expect(word(service(false), undefined, [])).toBe('Not live')
  expect(word(service(false), deploy('failed'), [])).toBe('Failed')
  expect(word(service(true), deploy('building'), [part({})])).toBe('Deploying')
  // The version before still runs.
  expect(word(service(true), deploy('failed'), [part({})])).toBe('Live')
  expect(word(service(true, true), deploy('ready'), [part({ state: 'stopped' })])).toBe('Stopped')
  const lost = { ...service(true), server_lost: true }
  expect(stateOf(lost, deploy('building'), [part({ state: 'unknown' })])).toEqual({
    word: 'Server does not answer',
    look: 'failed',
  })
  const some = [part({}), part({ state: 'failed' }), part({ state: 'starting' })]
  expect(word(service(true), deploy('ready'), some)).toBe('1 of 3 failed')
  expect(word(service(true), deploy('ready'), [part({ state: 'starting' })])).toBe('Starting')
})
