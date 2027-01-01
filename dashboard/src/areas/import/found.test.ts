import { describe, expect, it } from 'vitest'
import type { ImportItem } from '../../api/schema'
import { countInWords, previewOf, readForm, rulesInWords, sort, startedOf } from './found'

const item = (change: Partial<ImportItem>): ImportItem => ({
  kind: 'app',
  name: 'Web',
  project: 'Shop',
  environment: 'production',
  state: 'new',
  env_vars: [],
  notes: [],
  ...change,
})

describe('an import', () => {
  it('is sorted by what a person has to know', () => {
    const locked = 'The env var KEY is locked in Coolify. Add it here by hand.'
    const sorted = sort([
      item({ kind: 'project', name: 'Shop', environment: null, notes: ['Shared ones.'] }),
      item({ kind: 'environment', name: 'production' }),
      item({ notes: ['Here Railpack builds it.', locked] }),
      item({ name: 'API' }),
      item({ name: 'Web', environment: 'staging' }),
      item({ kind: 'compose', name: 'Stats', state: 'left_out', notes: ['Not yet.'] }),
      item({ kind: 'database', name: 'Cache', state: 'left_out', notes: ['Create it by hand.'] }),
    ])
    expect(sorted.places.map(({ environment, items }) => [environment, items.length])).toEqual([
      ['production', 2],
      ['staging', 1],
    ])
    expect(sorted.places[0]?.items[0]?.notes).toEqual(['Here Railpack builds it.'])
    expect(sorted.toType.map((one) => [one.item.name, one.note])).toEqual([
      ['Web', locked],
      ['Cache', 'Create it by hand.'],
    ])
    expect(sorted.leftOut.map(({ name, notes }) => [name, notes.length])).toEqual([
      ['Stats', 1],
      ['Cache', 1],
    ])
    expect(sorted.notes).toEqual(['Shop: Shared ones.'])
  })

  it('is counted without what is left out, also for kinds that are new', () => {
    const items = [
      item({ kind: 'project' }),
      item({}),
      item({}),
      item({ kind: 'domain' }),
      item({ kind: 'compose', state: 'left_out' }),
    ]
    expect(countInWords(items)).toBe('1 project, 2 apps and 1 domain')
    expect(countInWords(items.slice(0, 1))).not.toContain('and')
  })

  it('reads the answers of the server', () => {
    const answer = { plan_id: null, change: { after: { items: [item({})] }, warnings: ['Look.'] } }
    expect(previewOf(answer)).toEqual({ items: [item({})], warnings: ['Look.'] })
    expect(previewOf({ id: 'imp_1' })).toBeUndefined()
    expect(startedOf({ id: 'imp_1', audit_event_id: 'evt_1' }).id).toBe('imp_1')
    expect(startedOf({ plan_id: 'pln_1', change: {} })).toEqual({ planId: 'pln_1' })
  })
})

describe('the form', () => {
  it('becomes a request for Coolify', async () => {
    const form = new FormData()
    form.set('url', ' https://coolify.example.com ')
    form.set('token', '1|abc ')
    form.set('projects', 'Shop\n\n Blog \n')
    form.set('server_id', '')
    expect(await readForm('coolify', form, 'team_1')).toEqual({
      source: 'coolify',
      body: {
        team_id: 'team_1',
        url: 'https://coolify.example.com',
        token: '1|abc',
        projects: ['Shop', 'Blog'],
      },
    })
  })

  it('becomes a request for Dokploy, with the passphrase as it was typed', async () => {
    const form = new FormData()
    form.set('team_id', 'team_2')
    form.set('server_id', 'srv_2')
    form.set('export', new File(['{"salt":"x"}'], 'shop.dokploy'))
    form.set('passphrase', ' corner shop ')
    expect(await readForm('dokploy', form, 'team_1')).toEqual({
      source: 'dokploy',
      body: {
        team_id: 'team_2',
        server_id: 'srv_2',
        export: '{"salt":"x"}',
        passphrase: ' corner shop ',
      },
    })
  })
})

it('tells what a site had for its visitors', () => {
  const none = { allow_ips: [], block_ips: [], headers: {}, pages: {} }
  expect(rulesInWords(none)).toEqual([])
  const redirects = [{ from: '/old', to: '/new' }]
  const rules = {
    ...none,
    redirects,
    compress: true,
    searchable: true,
    bots: { ai: true, probes: true, names: ['SomeBot'], paths: ['/admin'] },
    allow_ips: ['10.0.0.0/8'],
    headers: { 'X-A': '1' },
    pages: { 404: 9 },
  }
  expect(rulesInWords(rules)).toEqual([
    'Only visitors from these addresses get in: 10.0.0.0/8',
    'Each answer has the header X-A: 1',
    'Visitors of /old are sent on to /new',
    'Its answers get smaller on their way',
    'Search engines may list its free address',
    'Bots that collect pages for AI are kept out',
    'Known break-in tries are kept out',
    'Bots with these names are kept out: SomeBot',
    'Nobody gets to these paths: /admin',
    'It has own pages for: 404',
  ])
})
