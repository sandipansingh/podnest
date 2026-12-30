import { expect, test } from 'vitest'
import { nextPage } from './next'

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
])('never leaves Podnest: %s', (search) => {
  expect(nextPage(search)).toBe('/projects')
})
