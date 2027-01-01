import { expect, test } from 'vitest'
import { places } from './facts'
import { map, service } from './fixtures'
import { layout } from './layout'

const drawn = (more: Parameters<typeof map>[0]) => layout(places('prj', map(more))[0]!.items)
const link = (from: string, to: string) => ({ from, to, env_vars: ['X'] })

type Drawn = ReturnType<typeof layout>
const at = ({ boxes }: Drawn, id: string) => boxes.find((box) => box.key === id)!
const overlaps = ({ boxes, width: w, height: h, size }: Drawn) => {
  for (const [i, a] of boxes.entries()) {
    if (a.x < 0 || a.y < 0 || a.x + size.width > w || a.y + size.height > h) return true
    for (const b of boxes.slice(i + 1)) {
      if (Math.abs(a.x - b.x) < size.width && Math.abs(a.y - b.y) < size.height) return true
    }
  }
  return false
}

test('it reads from left to right: an app, and then what it uses', () => {
  const result = drawn({
    services: [service('db', { kind: 'database' }), service('api'), service('web')],
    links: [link('web', 'api'), link('api', 'db'), link('web', 'db')],
  })
  const x = ['web', 'api', 'db'].map((id) => at(result, id).x)
  expect(x).toEqual(x.toSorted((a, b) => a - b))
  expect(new Set(x).size).toBe(3)
  expect(result.lines).toHaveLength(3)
  expect(overlaps(result)).toBe(false)
})

/** The IDs of boxes that a line runs through on its way. */
function crossed({ boxes, lines, size }: Drawn) {
  const found = new Set<string>()
  for (const { key, path } of lines) {
    const points = path.match(/-?[\d.]+/g)!.map(Number)
    let [x0, y0] = [points[0]!, points[1]!]
    for (let i = 2; i < points.length; i += 6) {
      const [x1, y1, x2, y2, x3, y3] = points.slice(i, i + 6) as [
        number,
        number,
        number,
        number,
        number,
        number,
      ]
      for (let t = 0; t <= 1; t += 0.05) {
        const mix = (a: number, b: number, c: number, d: number) =>
          a * (1 - t) ** 3 + 3 * b * t * (1 - t) ** 2 + 3 * c * t * t * (1 - t) + d * t ** 3
        const [x, y] = [mix(x0, x1, x2, x3), mix(y0, y1, y2, y3)]
        for (const box of boxes) {
          const inside =
            x > box.x + 1 && x < box.x + size.width - 1 && y > box.y && y < box.y + size.height
          if (inside) found.add(`${key} runs through ${box.key}`)
        }
      }
      ;[x0, y0] = [x3, y3]
    }
  }
  return [...found]
}

test('a line never runs behind a box, because it would seem to end there', () => {
  const chain = drawn({
    services: ['worker', 'web', 'api', 'db'].map((id) => service(id)),
    links: [link('worker', 'db'), link('web', 'api'), link('api', 'db'), link('web', 'db')],
  })
  expect(crossed(chain)).toEqual([])

  const circle = drawn({
    services: ['a', 'b', 'c'].map((id) => service(id)),
    links: [link('a', 'b'), link('b', 'c'), link('c', 'a'), link('b', 'a')],
  })
  expect(crossed(circle)).toEqual([])
})

test('services that use each other are still all drawn', () => {
  const result = drawn({
    services: [service('a'), service('b'), service('c')],
    links: [link('a', 'b'), link('b', 'a'), link('b', 'c'), link('c', 'b')],
  })
  expect(result.boxes).toHaveLength(3)
  expect(result.lines).toHaveLength(4)
  expect(overlaps(result)).toBe(false)
})

test('what is connected stands side by side', () => {
  const names = ['a', 'b', 'c', 'd']
  const result = drawn({
    services: [
      ...names.map((name) => service(name)),
      ...names.toReversed().map((name) => service(`db-${name}`, { kind: 'database' })),
    ],
    links: names.map((name) => link(name, `db-${name}`)),
  })
  for (const name of names) expect(at(result, name).y).toBe(at(result, `db-${name}`).y)
})

test('what has no connection stands in rows below, so 100 of them still fit', () => {
  const many = Array.from({ length: 100 }, (_, i) => service(`app-${i}`))
  const result = drawn({
    services: [...many, service('web'), service('db', { kind: 'database' })],
    links: [link('web', 'db')],
  })
  expect(result.boxes).toHaveLength(102)
  expect(overlaps(result)).toBe(false)
  expect(at(result, 'app-0').y).toBeGreaterThan(at(result, 'web').y)
  expect(result.height).toBeLessThan(4000)
})

test('100 connected ones are drawn at once', () => {
  const apps = Array.from({ length: 50 }, (_, i) => `app-${i}`)
  const start = performance.now()
  const result = drawn({
    services: apps.flatMap((id) => [service(id), service(`db-${id}`, { kind: 'database' })]),
    links: apps.flatMap((id, i) => [
      link(id, `db-${id}`),
      ...(i > 1 ? [link(id, 'db-app-0'), link(id, 'app-1')] : []),
    ]),
  })
  expect(performance.now() - start).toBeLessThan(200)
  expect(result.boxes).toHaveLength(100)
  expect(crossed(result)).toEqual([])
  expect(overlaps(result)).toBe(false)
})

test('a line to what is not shown is left out', () => {
  const result = drawn({
    services: [service('web'), service('api', { environment_id: 'staging' })],
    links: [link('web', 'api')],
  })
  expect(result.lines).toEqual([])
})

test('nothing gives an empty map', () => {
  expect(layout([])).toMatchObject({ boxes: [], lines: [], width: 0, height: 0 })
})

test('the names on a line stand between two boxes, never on one', () => {
  const { boxes, lines, size } = drawn({
    services: ['web', 'api', 'db'].map((id) => service(id)),
    links: [link('web', 'api'), link('api', 'db'), link('web', 'db')],
  })
  expect(lines.map((line) => line.envVars)).toEqual([['X'], ['X'], ['X']])
  for (const { middle } of lines) {
    for (const box of boxes) {
      expect(middle[0] > box.x && middle[0] < box.x + size.width).toBe(false)
    }
  }
  const spots = lines.map(({ middle: [x, y] }) => [x, y] as const)
  for (const [i, [x, y]] of spots.entries()) {
    for (const [otherX, otherY] of spots.slice(i + 1)) {
      if (x === otherX) expect(Math.abs(y - otherY)).toBeGreaterThan(20)
    }
  }
})

test('every line has its own way out of a box and into one', () => {
  const { boxes, lines, size } = drawn({
    services: ['api', 'worker', 'db', 'cache'].map((id) => service(id)),
    links: ['db', 'cache'].flatMap((to) => [link('api', to), link('worker', to)]),
  })
  const ends = lines.flatMap(({ path }) => {
    const numbers = path.match(/-?[\d.]+/g)!.map(Number)
    return [numbers.slice(0, 2).join(), numbers.slice(-2).join()]
  })
  expect(new Set(ends).size).toBe(8)
  for (const end of ends) {
    const [x, y] = end.split(',').map(Number) as [number, number]
    const on = boxes.some(
      (box) => (x === box.x || x === box.x + size.width) && y > box.y && y < box.y + size.height,
    )
    expect(on).toBe(true)
  }
})

test('names that show together stand apart', () => {
  const ids = Array.from({ length: 6 }, (_, i) => `app${i}`)
  const { lines } = drawn({
    services: ['web', ...ids, 'db', 'cache'].map((id) => service(id)),
    links: ids.flatMap((id) => [link('web', id), link(id, 'db'), link(id, 'cache')]),
  })
  for (const [i, a] of lines.entries()) {
    for (const b of lines.slice(i + 1)) {
      if (![b.from, b.to].some((id) => id === a.from || id === a.to)) continue
      if (a.middle[0] === b.middle[0])
        expect(Math.abs(a.middle[1] - b.middle[1])).toBeGreaterThan(20)
    }
  }
})
