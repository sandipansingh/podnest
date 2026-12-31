import { expect, test } from 'vitest'
import { domainsIn, filledIn, rolesForGroups } from './connection'

test('domains are split at commas, spaces and lines', () => {
  expect(domainsIn('acme.com, @shop.acme.com\nacme.org  ')).toEqual([
    'acme.com',
    '@shop.acme.com',
    'acme.org',
  ])
  expect(domainsIn('  ')).toEqual([])
})

test('only settings that were filled in and are different are sent', () => {
  const form = new FormData()
  form.set('issuer', 'https://login.acme.com')
  form.set('client_id', ' new ')
  form.set('client_secret', '')
  form.set('name', 'not a setting')
  const old = { issuer: 'https://login.acme.com', client_id: 'old' }
  expect(filledIn(form, 'oidc', old)).toEqual({ client_id: 'new' })
  // The server asks for the secret again when the issuer is new.
  form.set('issuer', 'https://other.example')
  expect(filledIn(form, 'oidc', old)).toEqual({ issuer: 'https://other.example', client_id: 'new' })
})

test('a group never makes an Owner, or more than the person is', () => {
  const role = (id: string, permissions: string[]) => ({
    id,
    name: id,
    permissions,
    built_in: false,
  })
  const roles = [role('owner', ['*']), role('admin', ['projects.*']), role('sso', ['sso.*'])]
  const mine = [{ id: 'team_1', name: '', role: '', permissions: ['projects.*'] }]
  expect(rolesForGroups(roles, mine, 'team_1').map((one) => one.id)).toEqual(['admin'])
  const owner = [{ id: 'team_1', name: '', role: '', permissions: ['*'] }]
  expect(rolesForGroups(roles, owner, 'team_1').map((one) => one.id)).toEqual(['admin', 'sso'])
})
