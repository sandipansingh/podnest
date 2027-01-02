import { expect, test } from 'vitest'
import type { Connection, Provider, ProviderField } from '../../api/schema'
import {
  changedSettings,
  groupsOf,
  makesWebhooks,
  messagesOf,
  needsSecrets,
  newSettings,
  savedValues,
  webhookOf,
} from './form'

const field = (id: string, more: Partial<ProviderField> = {}): ProviderField => ({
  id,
  name: id,
  help: '',
  secret: false,
  required: true,
  ...more,
})
const fields = [
  field('url'),
  field('user', { required: false }),
  field('token', { secret: true }),
  field('hook', { secret: true, required: false }),
]
const connection: Connection = {
  id: 'con_1',
  team_id: 'team_1',
  kind: 'git',
  provider: 'gitea',
  name: 'Our Gitea',
  status: 'ok',
  settings: [
    { name: 'url', secret: false, value: 'https://git.example.com' },
    { name: 'token', secret: true, value: null },
    { name: 'hook', secret: true, value: null },
  ],
}
const provider = (kind: string, id: string): Provider => ({
  kind,
  id,
  name: id,
  experimental: true,
  fields,
})

test('only providers that can be connected here are offered', () => {
  const all = [
    provider('notifications', 'email'),
    provider('clouds', 'hetzner'),
    provider('git', 'gitea'),
  ]
  const groups = groupsOf(all)
  expect(groups.map((group) => [group.kind, group.providers[0]?.id])).toEqual([
    ['git', 'gitea'],
    ['cloud', 'hetzner'],
  ])
})

test('a new connection leaves empty fields out and trims what is not secret', () => {
  expect(newSettings(fields, { url: ' https://a.example ', user: ' ', token: ' t ' })).toEqual({
    url: 'https://a.example',
    token: ' t ',
  })
})

test('nothing is sent when nothing changed', () => {
  const values = savedValues(connection)
  expect(values).toEqual({ url: 'https://git.example.com' })
  expect(changedSettings(connection, fields, values)).toEqual({})
  expect(changedSettings(connection, fields, { ...values, token: '' })).toEqual({})
})

test('a new token is sent alone, and a saved value can be removed', () => {
  const values = { ...savedValues(connection), token: 'new', hook: null }
  const changed = changedSettings(connection, fields, values)
  expect(changed).toEqual({ token: 'new', hook: null })
  expect(needsSecrets(fields, changed)).toBe(false)
})

test('another address needs the secrets again', () => {
  const changed = changedSettings(connection, fields, { url: 'https://b.example', user: 'ada' })
  expect(changed).toEqual({ url: 'https://b.example', user: 'ada' })
  expect(needsSecrets(fields, changed)).toBe(true)
})

test('a Git connection says when its host last sent a message', () => {
  const now = 1_800_000_000_000
  const heard = { kind: 'git', last_message_at: now - 180_000 } as const
  expect(messagesOf(heard, now)).toBe('Last message 3 minutes ago')
  expect(messagesOf({ kind: 'git' }, now)).toBe('No message about a push yet')
})

test('other connections never get a message, so they say nothing', () => {
  expect(messagesOf({ kind: 'dns' }, 0)).toBeUndefined()
})

test('a person adds the webhook address at every Git host but GitHub', () => {
  const address = 'https://podnest.example/api/v1/hooks/git/con_1'
  const of = (kind: string, host: string) =>
    webhookOf({ id: 'con_1', kind, provider: host } as Connection, 'https://podnest.example')
  expect(of('git', 'gitlab')).toBe(address)
  expect(of('git', 'git')).toBe(address)
  expect(of('git', 'github')).toBeUndefined()
  expect(of('registry', 'gitlab')).toBeUndefined()
})

test('Podnest adds the webhook itself where it can', () => {
  const at = (kind: string, host: string) => makesWebhooks({ kind, provider: host } as Connection)
  expect(['gitlab', 'gitea', 'forgejo'].every((host) => at('git', host))).toBe(true)
  expect(at('git', 'bitbucket')).toBe(false)
  expect(at('registry', 'gitlab')).toBe(false)
})
