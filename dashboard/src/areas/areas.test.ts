import { expect, test } from 'vitest'
import type { Role } from '../api/access'
import { areas, isUseful, pages } from './index'

const folders = Object.keys(import.meta.glob('./*/index.tsx'))

test('every folder exports a valid area', () => {
  expect(folders.length).toBeGreaterThan(5)
  expect(areas.length).toBe(folders.length)
  for (const area of areas) {
    expect(area.path, area.title).toMatch(/^\/[a-z-]+$/)
    expect(area.title, area.path).not.toBe('')
    expect(['main', 'settings', 'none'], area.path).toContain(area.nav)
    expect(area.Component, area.path).toBeTruthy()
  }
})

test('every link in the menus has an icon, and a group in the settings', () => {
  for (const { nav, icon, group, path } of areas) {
    if (nav === 'none') continue
    expect(icon, path).toBeTruthy()
    if (nav === 'settings') expect(group, path).toBeTruthy()
  }
})

test('no two pages share a path', () => {
  const paths = pages.map((page) => page.path)
  expect(new Set(paths).size).toBe(paths.length)
})

test('pages stay below the path of their area', () => {
  for (const area of areas) {
    for (const page of area.pages ?? []) {
      expect(page.path.startsWith(`${area.path}/`), page.path).toBe(true)
    }
  }
})

test('a link is only there for somebody who sees something behind it', () => {
  const role = (permissions: string[], extra: Partial<Role> = {}): Role => ({
    id: 'team_1',
    name: 'Acme',
    role: 'Some role',
    permissions,
    ...extra,
  })
  const links = areas.filter(({ nav }) => nav !== 'none')
  const of = (...roles: Role[]) =>
    links.filter((area) => isUseful(area, roles)).map(({ path }) => path)
  expect(of(role(['*']))).toEqual(links.map(({ path }) => path))
  const onlyOne = of(role(['*.read'], { project_id: 'prj_1' }))
  expect(onlyOne).toEqual(expect.arrayContaining(['/projects', '/databases', '/account', '/teams']))
  for (const path of ['/servers', '/connections', '/settings', '/problems']) {
    expect(onlyOne).not.toContain(path)
  }
  expect(of(role(['projects.read']))).not.toContain('/databases')
  // Its page asks for more than seeing the servers.
  expect(of(role(['servers.read']))).not.toContain('/server-safety')
  expect(of(role(['servers.protect']))).toContain('/server-safety')
  // Another role can give it.
  expect(of(role(['projects.read']), role(['servers.read'], { id: 'team_2' }))).toContain(
    '/servers',
  )
})
