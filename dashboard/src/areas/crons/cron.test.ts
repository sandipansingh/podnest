import { expect, test } from 'vitest'
import { changesOf, type CronRun, type Filled, isOpen, mayStop, readForm, took } from './cron'

const old: Filled = {
  name: 'Mails',
  schedule: '0 3 * * *',
  time_zone: 'Asia/Kolkata',
  command: 'npm run mails',
  limit_minutes: 60,
  run_if_missed: false,
  overlap: false,
  enabled: true,
}

test('reads the form, and a box without a tick means no', () => {
  const form = new FormData()
  for (const [name, value] of Object.entries({ ...old, schedule: ' 0  3 * * * ' })) {
    if (value !== false) form.set(name, value === true ? 'on' : String(value))
  }
  expect(readForm(form)).toEqual(old)
})

test('sends only what changed', () => {
  expect(changesOf(old, { ...old })).toEqual({})
  expect(changesOf(old, { ...old, enabled: false, command: 'true' })).toEqual({
    enabled: false,
    command: 'true',
  })
})

test('the service of a Compose project is read and compared too', () => {
  const form = new FormData()
  form.set('part', 'web')
  expect(readForm(form).part).toBe('web')
  expect(changesOf({ ...old, part: 'web' }, { ...old, part: 'web' })).toEqual({})
  expect(changesOf({ ...old, part: 'web' }, { ...old, part: 'worker' })).toEqual({ part: 'worker' })
})

test('a run that is being stopped is not over, and cannot be stopped again', () => {
  const run = (state: CronRun['state']) => ({ state }) as CronRun
  expect([isOpen(run('running')), mayStop(run('running'))]).toEqual([true, true])
  expect([isOpen(run('stopping')), mayStop(run('stopping'))]).toEqual([true, false])
  expect([isOpen(run('stopped')), mayStop(run('stopped'))]).toEqual([false, false])
})

test('says how long a run took', () => {
  const run = { started_at: 1_000, finished_at: 126_000 } as CronRun
  expect(took(run)).toBe('2 min 5 s')
  expect(took({ ...run, finished_at: 5_000 })).toBe('4 s')
  expect(took({ ...run, finished_at: null })).toBeUndefined()
})
