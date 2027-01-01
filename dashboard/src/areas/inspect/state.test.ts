import { expect, test } from 'vitest'
import { stateOf } from './state'

const of = (status: string, running = true) => {
  const { look, word } = stateOf({ status, running })
  return `${look}: ${word}`
}

test('says in plain words what a container does', () => {
  expect(of('Up 3 hours')).toBe('live: Running for 3 hours')
  expect(of('Up About a minute')).toBe('live: Running for about a minute')
  expect(of('Up Less than a second')).toBe('live: Running for less than a second')
  expect(of('Up 2 days (healthy)')).toBe('live: Running for 2 days')
  expect(of('Up 5 seconds (health: starting)')).toBe('building: Starting')
  expect(of('Up 2 days (unhealthy)')).toBe('failed: Does not answer its check')
  expect(of('Up 2 days (Paused)')).toBe('asleep: Paused')
  expect(of('Restarting (1) 20 seconds ago', false)).toBe('failed: Keeps restarting')
  expect(of('Exited (0) 4 hours ago', false)).toBe('asleep: Stopped 4 hours ago')
  // How Docker ends one that somebody stopped.
  expect(of('Exited (143) About an hour ago', false)).toBe('asleep: Stopped about an hour ago')
  expect(of('Exited (1) 2 days ago', false)).toBe('failed: Failed 2 days ago')
})

test('keeps what it cannot read', () => {
  expect(of('Created', false)).toBe('asleep: Created')
  expect(of('Up 3 hours (new thing)')).toBe('live: Up 3 hours (new thing)')
  expect(of('Dead', false)).toBe('asleep: Dead')
})
