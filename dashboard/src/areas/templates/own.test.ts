import { expect, test } from 'vitest'
import { guess, namesIn, namesInFile, variablesOf, webOf, wishesOf } from './own'

test('the names in a Compose file are found once and in order', () => {
  const file = 'a: ${HOST}\nb: $PORT ${DB_PASSWORD:-x} ${HOST}\nc: $$HOME $5'
  expect(namesIn([file, 'd: ${MORE}'])).toEqual(['HOST', 'PORT', 'DB_PASSWORD', 'MORE'])
  expect(namesInFile('proxy_pass $upstream; server_name ${HOST};')).toEqual(['HOST'])
})

test('a first guess comes from the name', () => {
  const from = (name: string) => guess(name).from
  expect(['DB_PASSWORD', 'SECRET_KEY'].map(from)).toEqual(['password', 'password'])
  expect(['HOST', 'APP_DOMAIN'].map(from)).toEqual(['address', 'address'])
  expect(['DB_HOST', 'MAIL', 'SMTP_HOST'].map(from)).toEqual(['person', 'person', 'person'])
})

test('only what belongs to a choice is sent', () => {
  const wishes = {
    MAIL: { from: 'person' as const, value: '', required: true, service: 'web' },
    DB: { from: 'fixed' as const, value: 'ghost', required: true },
    HOST: { from: 'address' as const, value: 'typed before', service: 'api' },
    GONE: { from: 'fixed' as const, value: 'x' },
  }
  const sent = variablesOf(['MAIL', 'DB', 'HOST', 'KEY'], wishes)
  expect(sent).toEqual([
    { name: 'MAIL', from: 'person', value: null, required: true },
    { name: 'DB', from: 'fixed', value: 'ghost' },
    { name: 'HOST', from: 'address', service: 'api' },
    { name: 'KEY', from: 'password' },
  ])
  expect(variablesOf(['MAIL', 'DB', 'HOST', 'KEY'], wishesOf(sent))).toEqual(sent)
})

test('empty pages are left out', () => {
  const rows = [
    { service: ' web ', port: '80', path: '' },
    { service: '', port: '', path: '/' },
  ]
  expect(webOf(rows)).toEqual([{ service: 'web', port: 80, path: '/' }])
})
