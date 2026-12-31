import { expect, test } from 'vitest'
import { describeScope, groupsOf, lost, tick } from './scope'

const projects = [
  { id: 'prj_2', name: 'Shop', team_id: 'team_1' },
  { id: 'prj_1', name: 'Blog', team_id: 'team_1' },
  { id: 'prj_3', name: 'Theirs', team_id: 'team_2' },
]
const environments = [
  { id: 'env_live', name: 'production', kind: 'production' as const },
  { id: 'env_test', name: 'staging', kind: 'standard' as const },
  { id: 'env_pull', name: 'pull-7', kind: 'preview' as const },
]
const services = [
  { id: 'svc_web', name: 'web', project_id: 'prj_2', environment_id: 'env_live' },
  { id: 'svc_api', name: 'api', project_id: 'prj_2', environment_id: 'env_live' },
  { id: 'svc_web2', name: 'web', project_id: 'prj_2', environment_id: 'env_test' },
  { id: 'svc_pull', name: 'web', project_id: 'prj_2', environment_id: 'env_pull' },
  { id: 'svc_x', name: 'x', project_id: 'prj_3', environment_id: 'env_live' },
]
const groups = groupsOf('team_1', projects, environments, services)

test('the apps of a team are listed by project, without previews', () => {
  expect(groups).toEqual([
    { id: 'prj_1', name: 'Blog', apps: [] },
    {
      id: 'prj_2',
      name: 'Shop',
      apps: [
        { id: 'svc_api', name: 'api' },
        // Only the environment tells these two apart.
        { id: 'svc_web', name: 'web (production)' },
        { id: 'svc_web2', name: 'web (staging)' },
      ],
    },
  ])
})

test('a project takes the place of its own apps', () => {
  expect(tick(['svc_web', 'svc_old'], 'svc_api', true, groups)).toEqual([
    'svc_web',
    'svc_old',
    'svc_api',
  ])
  expect(tick(['svc_web', 'svc_old'], 'prj_2', true, groups)).toEqual(['svc_old', 'prj_2'])
  expect(tick(['svc_old', 'prj_2'], 'prj_2', false, groups)).toEqual(['svc_old'])
})

test('what is deleted or hidden is still counted', () => {
  expect(lost(['svc_web', 'svc_old'], groups)).toEqual(['svc_old'])
  expect(describeScope([], groups)).toBe('The whole team')
  expect(describeScope(['svc_api', 'prj_1'], groups)).toBe('Only Blog, api')
  expect(describeScope(['svc_api', 'svc_old'], groups)).toBe('Only api, 1 that you cannot see')
})
