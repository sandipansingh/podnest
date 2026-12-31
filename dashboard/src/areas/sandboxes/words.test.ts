import { expect, test } from 'vitest'
import { imagesOf, isolationOf, isOpen, runStateOf, settingsOf, stateOf } from './words'

test('a state is one word', () => {
  expect(stateOf({ state: 'waiting' }).word).toBe('Starting')
  expect(stateOf({ state: 'ended' }).look).toBe('asleep')
})

test('a command that ended with another code than 0 is shown as such', () => {
  expect(runStateOf({ state: 'done', exit_code: 0 }).word).toBe('Done')
  expect(runStateOf({ state: 'done', exit_code: 2 })).toEqual({
    look: 'failed',
    word: 'Exit code 2',
  })
  expect(runStateOf({ state: 'failed' }).word).toBe('Failed')
  expect([isOpen({ state: 'running' }), isOpen({ state: 'done' })]).toEqual([true, false])
})

test('it says whether the kernel is shared', () => {
  expect(isolationOf({ isolation: 'gvisor' })).toBe('Own kernel (gVisor)')
  expect(isolationOf({ isolation: 'container' })).toBe("The server's kernel")
  expect(isolationOf({ isolation: null })).toBe('–')
})

test('images stand on lines, each once', () => {
  expect(imagesOf(' alpine:3.22\n\npython:3.13-slim, alpine:3.22 ')).toEqual([
    'alpine:3.22',
    'python:3.13-slim',
  ])
})

test('a server that is not asked for stays', () => {
  const saved = {
    enabled: false,
    server_id: 'srv_2',
    only_gvisor: false,
    per_team: 3,
    at_once: 5,
    images: [],
  }
  const form = new FormData()
  form.set('enabled', 'on')
  form.set('per_team', '2')
  form.set('at_once', '4')
  form.set('images', 'alpine:3.22')
  expect(settingsOf(form, saved)).toEqual({
    enabled: true,
    server_id: 'srv_2',
    only_gvisor: false,
    per_team: 2,
    at_once: 4,
    images: ['alpine:3.22'],
  })
})
