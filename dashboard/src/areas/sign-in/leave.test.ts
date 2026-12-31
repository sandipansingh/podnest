import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { openLoginPage } from './leave'

const assign = vi.fn<(url: string) => void>()
beforeEach(() => vi.stubGlobal('window', { location: { assign } }))
afterEach(() => assign.mockClear())

test('opens a web address', () => {
  openLoginPage('https://login.example/authorize?a=1')
  expect(assign).toHaveBeenCalledWith('https://login.example/authorize?a=1')
})

test.each([
  'javascript:alert(1)',
  ' JavaScript:alert(1)',
  'java\nscript:alert(1)',
  'data:text/html,hi',
  'file:///etc',
  '/account',
  '',
])('never opens %j', (url) => {
  expect(() => openLoginPage(url)).toThrow('not a web address')
  expect(assign).not.toHaveBeenCalled()
})
