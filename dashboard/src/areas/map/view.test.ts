import { expect, test } from 'vitest'
import { fitAll, fitWidth, keepNear, reveal, scroll, type View, zoomAt } from './view'

const room = { left: 72, top: 40, width: 1000, height: 600, full: { width: 1112, height: 680 } }
const bounds = { x: 0, y: 0, width: 500, height: 300 }
const onScreen = (view: View, x: number, y: number) => [
  view.x + x * view.zoom,
  view.y + y * view.zoom,
]

test('what is under the mouse stays there while zooming', () => {
  const before: View = { x: 30, y: -20, zoom: 1 }
  const after = zoomAt(before, 1.4, { x: 230, y: 180 })
  expect(after.zoom).toBe(1.4)
  expect(onScreen(after, 200, 200)).toEqual([230, 180])
})

test('zoom has limits, and at a limit nothing moves', () => {
  expect(zoomAt({ x: 0, y: 0, zoom: 1 }, 99, { x: 0, y: 0 }).zoom).toBe(2)
  const smallest: View = { x: 5, y: 5, zoom: 0.2 }
  expect(zoomAt(smallest, 0.01, { x: 300, y: 300 })).toEqual(smallest)
})

test('a small map stands in the middle, also when its cards went far to the left', () => {
  for (const x of [0, -900]) {
    const view = fitAll({ ...bounds, x }, room)
    const [left, top] = onScreen(view, x, 0) as [number, number]
    const [right, bottom] = onScreen(view, x + 500, 300) as [number, number]
    expect(left - 72).toBeCloseTo(1072 - right)
    expect(top - 40).toBeCloseTo(640 - bottom)
  }
})

test('a tall map starts at its top with readable words, and fits whole when asked', () => {
  const tall = { ...bounds, width: 900, height: 2000 }
  const start = fitWidth(tall, room)
  expect(start.zoom).toBeGreaterThan(1)
  expect(start.y).toBe(40)
  const all = fitAll(tall, room)
  expect(all.zoom * 2000).toBeLessThanOrEqual(600)
})

test('the cards cannot get lost outside', () => {
  const view = keepNear({ x: 9000, y: -9000, zoom: 1 }, bounds, room.full)
  expect(view.x).toBeLessThan(room.full.width)
  expect(view.y + 300).toBeGreaterThan(0)
  const fine: View = { x: 400, y: 100, zoom: 1 }
  expect(keepNear(fine, bounds, room.full)).toEqual(fine)
})

test('the wheel moves the map only towards cards that are out of sight, else the page scrolls', () => {
  const all: View = { x: 100, y: 100, zoom: 1 }
  expect(scroll(all, 0, 50, bounds, room)).toBe(all)
  const tall = { ...bounds, height: 2000 }
  const down = scroll(all, 0, 50, tall, room)
  expect(down).toEqual({ x: 100, y: 50, zoom: 1 })
  // It stops at the last card.
  const end = scroll(all, 0, 99_999, tall, room)
  expect(end.y + 2000).toBe(640)
  expect(scroll(end, 0, 50, tall, room)).toBe(end)
  expect(scroll(end, 0, -50, tall, room).y).toBe(end.y + 50)
})

test('a card that the keyboard reaches comes into sight', () => {
  const view: View = { x: 0, y: 0, zoom: 1 }
  const card = { x: 300, y: 1000, width: 244, height: 120 }
  const moved = reveal(view, card, room)
  expect(moved.y + 1120).toBe(640)
  expect(moved.x).toBe(0)
  expect(reveal(moved, card, room)).toBe(moved)
})
