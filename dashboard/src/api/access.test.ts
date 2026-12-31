import { expect, test } from 'vitest'
import { allows, type Role } from './access'

const role = (permissions: string[], extra: Partial<Role> = {}): Role => ({
  id: 'team_1',
  name: 'Acme',
  role: 'Some role',
  permissions,
  ...extra,
})
const place = { team_id: 'team_1', project_id: 'prj_1', environment_id: 'env_1' }

test.each([
  ['*', 'services.delete', true],
  ['*.read', 'services.read', true],
  ['*.read', 'services.delete', false],
  ['services.*', 'services.delete', true],
  ['services.*', 'projects.delete', false],
  ['services.delete', 'services.delete', true],
  ['services.delete', 'services.create', false],
])('a role with %s and the permission %s: %s', (given, wanted, answer) => {
  expect(allows([role([given])], wanted, place)).toBe(answer)
})

test('a role of another team does not count', () => {
  expect(allows([role(['*'], { id: 'team_2' })], 'services.delete', place)).toBe(false)
})

test('a role for one project covers only that project', () => {
  const roles = [role(['*'], { project_id: 'prj_1' })]
  expect(allows(roles, 'services.delete', place)).toBe(true)
  expect(allows(roles, 'services.delete', { ...place, project_id: 'prj_2' })).toBe(false)
  expect(allows(roles, 'projects.create', { team_id: 'team_1' })).toBe(false)
})

test('a role for one environment covers only that environment', () => {
  const roles = [role(['*'], { project_id: 'prj_1', environment_id: 'env_1' })]
  expect(allows(roles, 'services.delete', place)).toBe(true)
  expect(allows(roles, 'services.delete', { ...place, environment_id: 'env_2' })).toBe(false)
  expect(allows(roles, 'projects.delete', { team_id: 'team_1', project_id: 'prj_1' })).toBe(false)
})

test('one fitting role among several is enough', () => {
  const roles = [role(['*.read']), role(['services.*'], { project_id: 'prj_1' })]
  expect(allows(roles, 'services.delete', place)).toBe(true)
})

test('without a place, only a role for a whole team counts', () => {
  expect(allows([role(['servers.*'])], 'servers.update')).toBe(true)
  expect(allows([role(['*'], { project_id: 'prj_1' })], 'servers.update')).toBe(false)
})
