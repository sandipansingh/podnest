import { expect, test } from 'vitest'
import type { Deploy, Preview, Service } from '../../api/schema'
import {
  canHear,
  changedText,
  endOf,
  linesOf,
  nameOf,
  ofImage,
  originOf,
  sourcesFor,
  stateOf,
  urlsOf,
  varsWith,
  varsWithout,
} from './preview'

const preview = (change: Partial<Preview> = {}): Preview => ({
  id: 'prv_1',
  service_id: 'svc_1',
  environment_id: 'env_1',
  copy_id: 'svc_2',
  pull_request: 7,
  branch: 'blue',
  title: 'Make it blue',
  from_fork: false,
  commit_sha: 'a'.repeat(40),
  needs_approval: false,
  created_at: 1_000,
  pages: [],
  ...change,
})

const live: Deploy = {
  id: 'dep_1',
  service_id: 'svc_2',
  number: 1,
  state: 'ready',
  live: true,
  trigger: 'push',
  created_at: 1_000,
}

test('a preview that waits for a person says so, also while an earlier commit is live', () => {
  expect(stateOf(preview({ needs_approval: true }), live).word).toBe('Needs approval')
  expect(stateOf(preview(), live).word).toBe('Live')
  expect(stateOf(preview(), { ...live, live: false, state: 'failed' }).word).toBe('Failed')
  expect(stateOf(preview()).word).toBe('Waiting')
})

test('it is told who made a change, as far as the Git host says it', () => {
  expect(originOf(preview())).toBe('')
  expect(originOf(preview({ author: 'ada', from_repo: 'acme/shop' }))).toBe('By ada')
  expect(originOf(preview({ author: 'eve', from_fork: true, from_repo: 'eve/shop' }))).toBe(
    'By eve, from eve/shop',
  )
  expect(originOf(preview({ from_fork: true }))).toBe('From another repository')
})

test('only code at a Git host that can send messages gets previews', () => {
  expect(canHear({ kind: 'github', repo: 'acme/shop' })).toBe(true)
  expect(canHear({ kind: 'git', repo: 'acme/shop', connection_id: 'con_1' })).toBe(true)
  expect(canHear({ kind: 'git', repo: 'https://example.com/shop.git' })).toBe(false)
  expect(canHear({ kind: 'image', repo: 'nginx' })).toBe(false)
  expect(canHear(null)).toBe(false)
})

test('a branch and a pull request are named as people do', () => {
  expect(nameOf(preview())).toBe('pull request 7')
  expect(nameOf(preview({ pull_request: null }))).toBe('branch blue')
})

test('a project shows all its pages, and an app its only one', () => {
  const url = 'https://shop-pr-7.example.com'
  const admin = 'https://shop-pr-7--admin.example.com'
  const pages = [
    { name: 'web', url },
    { name: 'admin', url: admin },
  ]
  expect(urlsOf(preview({ url, pages }))).toEqual([url, admin])
  expect(urlsOf(preview({ url }))).toEqual([url])
  expect(urlsOf(preview())).toEqual([])
})

test('empty lines are no branch names', () => {
  expect(linesOf(' feature/* \n\nfix/*\n')).toEqual(['feature/*', 'fix/*'])
  expect(linesOf('')).toEqual([])
})

test('a preview without its data says so, not how an older deploy went', () => {
  const data = (state: 'waiting' | 'failed' | 'ready') => ({ data: { state } })
  expect(stateOf(preview(data('waiting')), live).word).toBe('Copying data')
  expect(stateOf(preview(data('failed'))).word).toBe('No data')
  expect(stateOf(preview(data('ready')), live).word).toBe('Live')
})

test('only a database beside the app whose data can be hidden is offered', () => {
  const service = (id: string, engine?: string, change?: Partial<Service>) =>
    ({
      id,
      kind: 'database',
      server_id: 'a',
      environment_id: 'e',
      database: engine && { engine },
      ...change,
    }) as Service
  const app = service('app', undefined, { kind: 'app' })
  const all = [
    app,
    service('good', 'mysql'),
    service('redis', 'redis'),
    service('far', 'postgres', { server_id: 'b' }),
    service('other', 'postgres', { environment_id: 'f' }),
  ]
  expect(sourcesFor(app, all).map(({ id }) => id)).toEqual(['good'])
})

test('the offer to undo names what was switched', () => {
  expect(changedText('Web', { on: false })).toBe('Previews of Web were switched off.')
  expect(changedText('Web', { comments: false })).toBe(
    'Comments about previews of Web were switched off.',
  )
  expect(changedText('Web', { only_touched: true })).toBe(
    'Web gets previews only for pull requests that change what it watches.',
  )
})

test('the list of env vars for previews is sent whole, without the saved values', () => {
  const saved = [
    { name: 'APP_URL', value: 'https://old', secret: false, build_time: true },
    { name: 'KEY', value: null, secret: true, build_time: false },
  ]
  const url = { name: 'APP_URL', value: '${PODNEST_URL}', secret: false, build_time: true }
  const key = { name: 'KEY', secret: true, build_time: false }
  expect(varsWith(saved, [url])).toEqual([key, url])
  expect(varsWithout(saved, 'APP_URL')).toEqual([key])
})

test('a label is told when it is set and when it is taken away', () => {
  expect(changedText('Web', { label: 'preview' })).toContain('with the label preview')
  expect(changedText('Web', { label: '' })).toContain('any label or none')
})

test('an image gets previews by its tag, and they end by themselves', () => {
  expect(ofImage({ kind: 'image', repo: 'nginx' })).toBe(true)
  expect(ofImage({ kind: 'git', repo: 'acme/shop' })).toBe(false)
  const end = new Date(2027, 0, 15, 12).getTime()
  expect(endOf(preview({ tag: 'pr-7', closes_at: end }))).toContain('January 15')
  expect(endOf(preview())).toBeUndefined()
})

test('it is told which pull requests count by their target', () => {
  expect(changedText('Web', { any_base: true })).toContain('into any branch')
  expect(changedText('Web', { any_base: false })).toContain('into its own branch')
})
