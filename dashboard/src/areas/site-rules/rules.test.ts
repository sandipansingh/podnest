import { expect, test } from 'vitest'
import { headersOf, linesOf, textOf } from './rules'

test('each line is one address, and empty lines do not count', () => {
  expect(linesOf(' 10.0.0.1 \r\n\n 10.0.0.0/8\n')).toEqual(['10.0.0.1', '10.0.0.0/8'])
  expect(linesOf('  ')).toEqual([])
})

test('a header is a name and a value, which may hold colons', () => {
  const text = 'X-Frame-Options: DENY\n\n Link:  <https://a.test>; rel=me \nX-Empty:'
  const headers = { 'X-Frame-Options': 'DENY', Link: '<https://a.test>; rel=me', 'X-Empty': '' }
  expect(headersOf(text)).toEqual({ headers })
  expect(headersOf(textOf(headers))).toEqual({ headers })
})

test('a line that is not a header is named', () => {
  expect(headersOf('X-A: 1\nnonsense')).toEqual({ wrong: 'nonsense' })
  expect(headersOf(': 1')).toEqual({ wrong: ': 1' })
  expect(headersOf('X-A: 1\nX-A: 2')).toEqual({ wrong: 'X-A: 2' })
})
