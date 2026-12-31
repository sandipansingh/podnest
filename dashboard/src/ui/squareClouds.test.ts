import { expect, test } from 'vitest'
import { CELL, GROWN, PER_SECOND, squares } from './squareClouds'

const keys = (time: number) => new Set(squares(1280, 800, time).map(({ x, y }) => `${x} ${y}`))

test.each([
  [1280, 800],
  [390, 844],
])('the middle stays free for the form at %i by %i', (width, height) => {
  for (let time = 0; time < 60; time += 3) {
    for (const { x, y } of squares(width, height, time)) {
      const inForm =
        (x + 1) * CELL > width / 2 - 182 &&
        x * CELL < width / 2 + 182 &&
        (y + 1) * CELL > height / 2 - 250 &&
        y * CELL < height / 2 + 250
      expect(inForm).toBe(false)
    }
  }
})

test('the clouds grow out of their corners at the start', () => {
  const [first, soon, full] = [keys(0).size, keys(0.3).size, keys(1).size]
  expect(first).toBeLessThan(full / 3)
  expect(soon).toBeGreaterThan(first)
  expect(soon).toBeLessThan(full)
  // Corners, not the whole page: about 220 of 1000.
  expect(full).toBeGreaterThan(190)
  expect(full).toBeLessThan(250)
})

test('only a few squares change at once', () => {
  let changed = 0
  for (let i = 0; i < 100; i++) {
    const [before, after] = [keys(GROWN + i / PER_SECOND), keys(GROWN + (i + 1) / PER_SECOND)]
    changed += [...before].filter((key) => !after.has(key)).length
    changed += [...after].filter((key) => !before.has(key)).length
  }
  // The calm of the page depends on it: about 10 to 20 of 200 in one second.
  expect(changed / 10).toBeGreaterThan(8)
  expect(changed / 10).toBeLessThan(22)
})
