import { expect, test } from 'vitest'
import { isError } from './level'

test('a line is an error only if it says so itself', () => {
  for (const text of [
    '{"level":"error","msg":"no route"}',
    '{"time":1767225600000,"level":50,"msg":"no route"}',
    '{"severity":"CRITICAL","message":"no disk"}',
    'ERROR: relation "carts" does not exist',
    'ERROR no route',
    '[ERROR] no route',
    'FATAL:  password authentication failed for user "shop"',
    '2027-01-01 10:00:00.123 UTC [34] ERROR:  relation "carts" does not exist',
    '2027-01-01T10:00:00.123+05:30 ERROR shop::cart: no route',
    '2027/01/01 10:00:00 [error] 12#12: *1 open() failed',
    '[2027-01-01 10:00:00] [CRITICAL] no disk',
    'time=2027-01-01T10:00:00Z level=error msg="no route"',
  ]) {
    expect(isError(text), text).toBe(true)
  }
})

test('normal lines on the error output are not', () => {
  for (const text of [
    '',
    '2027-01-01 10:00:00.123 UTC [34] LOG:  checkpoint complete: wrote 3 buffers',
    'LOG: checkpoint complete',
    'ok=12 failed=0 errors=0',
    'ERRORS: 0',
    'ERROR_LOG is /var/log/app',
    'GET /error 200',
    'No error found',
    '2027/01/01 10:00:00 [notice] 1#1: start worker processes',
    'INFO:root:an error was fixed',
    '{"level":"info","msg":"the error is gone"}',
    '{"level":30,"error":null}',
    '{"level":"error"',
    '{"msg":"level=error"}',
  ]) {
    expect(isError(text), text).toBe(false)
  }
})

test('a long line of digits takes no time', () => {
  const begin = performance.now()
  isError('1 '.repeat(50_000))
  isError('1'.repeat(100_000))
  expect(performance.now() - begin).toBeLessThan(100)
})
