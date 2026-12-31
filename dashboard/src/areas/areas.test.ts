import { expect, test } from 'vitest'
import { areas, pages } from './index'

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
