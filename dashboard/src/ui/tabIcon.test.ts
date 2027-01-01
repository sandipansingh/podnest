import { expect, test } from 'vitest'
import design from '../../design/logo/favicon.svg?raw'
import icon from '../../public/favicon.svg?raw'

test('the tab icon brings its own background, so it shows on light and dark tab bars', () => {
  // The system's theme says nothing about the tab bar: a dark browser can run on a light system.
  expect(icon).not.toContain('prefers-color-scheme')
  expect(icon).toMatch(/<rect width="64" height="64"[^>]* fill="#000"/)
  expect(icon).toContain('<g fill="#fff"')
})

test('the tab icon is the one from the design folder', () => {
  expect(icon).toBe(design)
})
