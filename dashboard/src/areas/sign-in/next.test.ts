import { beforeEach, expect, test, vi } from 'vitest'
import { keepNext, nextPage, takeNext } from './next'

test('goes back to the page someone came from', () => {
  expect(nextPage('?next=%2Fprojects%2F1%3Ftab%3Dlogs')).toBe('/projects/1?tab=logs')
})

test.each([
  '',
  '?next=',
  '?next=projects',
  '?next=https://bad.example',
  '?next=//bad.example',
  '?next=/%5Cbad.example',
  '?next=/%09/bad.example',
  '?next=/a%0A',
  '?next=javascript:alert(1)',
  '?next=/.//bad.example',
  '?next=/a/..//bad.example',
  '?next=/a/..%5C%5Cbad.example',
])('never leaves Podnest: %s', (search) => {
  expect(nextPage(search)).toBe('/projects')
})

beforeEach(() => {
  const kept = new Map<string, string>()
  vi.stubGlobal('sessionStorage', {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => kept.set(key, value),
    removeItem: (key: string) => kept.delete(key),
  })
})

test('keeps the page over the login page of a company, once', () => {
  keepNext('?next=%2Fteams%3Fa%3D1+2')
  expect(takeNext()).toBe('/teams?a=1%202')
  expect(takeNext()).toBe('/projects')
})

test('forgets an old page, and never keeps another site', () => {
  keepNext('?next=/teams', 0)
  expect(takeNext(16 * 60 * 1000)).toBe('/projects')
  keepNext('?next=//bad.example')
  expect(takeNext()).toBe('/projects')
})
