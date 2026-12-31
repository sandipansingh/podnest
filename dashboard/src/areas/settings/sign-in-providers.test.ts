import { expect, test } from 'vitest'
import type { Provider, ProviderField } from '../../api/schema'
import { returnAddress, signInKinds, startsAt, toSend } from './sign-in-providers'

const field = (id: string, secret = false): ProviderField => ({
  id,
  name: id,
  help: '',
  secret,
  required: true,
})
const fields = [field('address'), field('client_id'), field('client_secret', true)]
const saved = {
  provider: 'gitlab',
  name: 'GitLab',
  settings: { client_id: 'podnest' },
  callback_url: 'https://podnest.example.com/api/v1/sign-in/with/gitlab/callback',
}

test('lists only what people can sign in with, and not OpenID Connect in general', () => {
  const provider = (kind: string, id: string): Provider => ({
    kind,
    id,
    name: id,
    experimental: true,
    fields: [],
  })
  const all = [
    provider('sign_in', 'google'),
    provider('sign_in', 'oidc'),
    provider('dns', 'cloudflare'),
    provider('sign_in', 'github'),
  ]
  expect(signInKinds(all).map(({ id }) => id)).toEqual(['github', 'google'])
})

test('makes the same return address as the server', () => {
  expect(returnAddress('podnest.example.com', 'gitlab')).toBe(saved.callback_url)
})

test('never has the saved secret, and leaves it out when it stays', () => {
  const values = startsAt(fields, saved)
  expect(values).toEqual({ address: '', client_id: 'podnest' })
  expect(toSend(fields, values, saved)).toEqual({
    settings: { client_id: 'podnest' },
    moved: false,
  })
})

test('a new secret alone does not end the accounts, but another app does', () => {
  const values = { address: '', client_id: 'podnest', client_secret: ' new ' }
  expect(toSend(fields, values, saved)).toEqual({
    settings: { client_id: 'podnest', client_secret: 'new' },
    moved: false,
  })
  expect(toSend(fields, { ...values, client_id: 'other' }, saved).moved).toBe(true)
  expect(toSend(fields, values).moved).toBe(false)
})
