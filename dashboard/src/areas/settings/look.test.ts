// @ts-expect-error The dashboard is for browsers, so it has no types for Node.
import { readFileSync } from 'node:fs'
import { expect, test } from 'vitest'
import { changesOf, COLORS, contrast, hardToSee, logoProblem, lookOf } from './look'

const own = lookOf({})

test('without own settings it is the look of Podnest', () => {
  expect(own).toEqual({
    name: '',
    logo: null,
    colors: { button: '#ffffff', button_text: '#000000', focus: '#ffffff' },
  })
  expect(changesOf(own, own)).toEqual({})
})

test('the own colors are those of the design', () => {
  const tokens = readFileSync('design/tokens.css', 'utf8')
  for (const color of COLORS) {
    expect(tokens).toContain(`--${color.name.replace('_', '-')}: ${color.own};`)
  }
})

test('only what is different is sent', () => {
  const colors = { ...own.colors, button: '#ff5500' }
  expect(changesOf(own, { ...own, name: ' Acme ' })).toEqual({ name: 'Acme' })
  expect(changesOf(own, { ...own, colors })).toEqual({ colors: { button: '#ff5500' } })
})

test('null puts back what was changed', () => {
  const saved = lookOf({ name: 'Acme', logo: 'data:x', colors: { focus: '#ff5500' } })
  expect(saved.colors).toEqual({ ...own.colors, focus: '#ff5500' })
  expect(changesOf(saved, own)).toEqual({ name: null, logo: null, colors: null })
})

test('it warns about colors that cannot be seen', () => {
  expect(contrast('#ffffff', '#000000')).toBeCloseTo(21)
  expect(hardToSee(own.colors)).toEqual([])
  expect(hardToSee({ button: '#eeeeee', button_text: '#ffffff', focus: '#ffffff' })).toHaveLength(1)
  expect(hardToSee({ button: '#111111', button_text: '#ffffff', focus: '#111111' })).toHaveLength(2)
})

test('a file that cannot be a logo is refused before it is sent', () => {
  expect(logoProblem({ type: 'image/png', size: 256 * 1024 })).toBeUndefined()
  expect(logoProblem({ type: 'image/png', size: 256 * 1024 + 1 })).toMatch(/larger/)
  expect(logoProblem({ type: 'image/svg+xml', size: 10 })).toMatch(/PNG, JPEG or WebP/)
})
