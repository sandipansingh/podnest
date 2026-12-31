import { expect, test } from 'vitest'
import type { Role } from '../../api/access'
import { holds, inWords, mayGive, things, toggle } from './permissions'

const role = (permissions: string[], project_id?: string): Role => ({
  id: 'team_1',
  name: 'Shop',
  role: 'Own',
  permissions,
  project_id,
})

test('a wildcard holds what it covers, and nothing more', () => {
  expect(holds(['*'], 'projects.*')).toBe(true)
  expect(holds(['*.read'], 'projects.read')).toBe(true)
  expect(holds(['*.read'], 'projects.update')).toBe(false)
  expect(holds(['projects.*'], 'projects.delete')).toBe(true)
  expect(holds(['projects.read'], 'projects.*')).toBe(false)
  expect(holds(['projects.read'], '*.read')).toBe(false)
  expect(holds(['*.read'], '*')).toBe(false)
})

test('nobody gives more than they have, or in another place', () => {
  const admin = [role(['*.read', 'projects.*'])]
  expect(mayGive(admin, ['*.read', 'projects.create'], { team_id: 'team_1' })).toBe(true)
  expect(mayGive(admin, ['*'], { team_id: 'team_1' })).toBe(false)
  expect(mayGive(admin, ['*.read'], { team_id: 'team_2' })).toBe(false)

  const ofOneProject = [role(['*'], 'prj_1')]
  expect(mayGive(ofOneProject, ['*'], { team_id: 'team_1' })).toBe(false)
  expect(mayGive(ofOneProject, ['*'], { team_id: 'team_1', project_id: 'prj_1' })).toBe(true)
})

test('permissions are said in words', () => {
  expect(inWords('*')).toBe('Everything')
  expect(inWords('*.read')).toBe('Read everything')
  expect(inWords('env_vars.*')).toBe('Env vars: everything')
  expect(inWords('deploys.rollback')).toBe('Deploys: go back')
  // One that this page does not know yet is still shown.
  expect(inWords('robots.dance')).toBe('robots.dance')
})

test('a wider permission takes the place of those it covers', () => {
  expect(toggle(['projects.read', 'logs.read'], 'projects.*')).toEqual(['logs.read', 'projects.*'])
  expect(toggle(['projects.read', 'deploys.create'], '*.read')).toEqual([
    '*.read',
    'deploys.create',
  ])
  expect(toggle(['*.read'], '*.read')).toEqual([])
  expect(toggle(['robots.dance'], 'projects.read')).toEqual(['projects.read', 'robots.dance'])
})

test('every permission is listed once', () => {
  const all = things.flatMap((thing) => thing.verbs.map((verb) => `${thing.name}.${verb}`))
  expect(new Set(all).size).toBe(all.length)
})
