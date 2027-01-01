import { beforeEach, expect, test, vi } from 'vitest'
import { arrange, load, placesOf, save } from './arrange'
import { places } from './facts'
import { map, service } from './fixtures'
import { layout } from './layout'

const link = (from: string, to: string) => ({ from, to, env_vars: ['X'] })
const services = ['web', 'api', 'db', 'alone'].map((id) => service(id))
const links = [link('web', 'api'), link('api', 'db')]
const auto = (more = services) => layout(places('prj', map({ services: more, links }))[0]!.items)
type Result = ReturnType<typeof arrange>
const at = ({ boxes }: Result, id: string) => {
  const { x, y } = boxes.find((box) => box.key === id)!
  return [x, y]
}
const path = ({ lines }: Result, key: string) => lines.find((line) => line.key === key)!.path
const ends = (line: string) => {
  const numbers = line.match(/-?[\d.]+/g)!.map(Number)
  return [numbers.slice(0, 2), numbers.slice(-2)]
}

test('without saved places it is the automatic map', () => {
  const plain = auto()
  const result = arrange(plain, undefined)
  expect(result.boxes).toEqual(plain.boxes)
  expect(result.lines).toEqual(plain.lines)
  expect(result.bounds).toEqual({ x: 0, y: 0, width: plain.width, height: plain.height })
})

test('a moved card stands where it was put, and only its own lines change', () => {
  const plain = auto()
  const saved = { ...placesOf(plain.boxes), db: [-500, 900] as [number, number] }
  const result = arrange(plain, saved)
  expect(at(result, 'db')).toEqual([-500, 900])
  expect(at(result, 'web')).toEqual(at(arrange(plain, undefined), 'web'))
  expect(path(result, 'web api')).toBe(path(arrange(plain, undefined), 'web api'))
  expect(path(result, 'api db')).not.toBe(path(arrange(plain, undefined), 'api db'))
  expect(result.bounds.x).toBe(-500)
})

test('a line leaves and enters at the sides that face each other', () => {
  // Without `web`, so that no other line shares a side.
  const plain = auto(services.slice(1))
  const { width, height } = plain.size
  const put = (x: number, y: number) =>
    ends(path(arrange(plain, { ...placesOf(plain.boxes), api: [0, 0], db: [x, y] }), 'api db')) as [
      [number, number],
      [number, number],
    ]
  expect(put(600, 0)).toEqual([
    [width, height / 2],
    [600, height / 2],
  ])
  expect(put(-600, 0)).toEqual([
    [0, height / 2],
    [-600 + width, height / 2],
  ])
  // Side to side wins, even when it is further up or down.
  expect(put(300, 900)).toEqual([
    [width, height / 2],
    [300, 900 + height / 2],
  ])
  expect(put(0, 500)).toEqual([
    [width / 2, height],
    [width / 2, 500],
  ])
  expect(put(0, -500)).toEqual([
    [width / 2, 0],
    [width / 2, -500 + height],
  ])
})

test('a new service never lands on a card that somebody placed', () => {
  const before = auto()
  const saved = placesOf(before.boxes)
  const after = auto([...services, service('new'), service('newer')])
  const spot = after.boxes.find((box) => box.key === 'new')!
  saved.alone = [spot.x + 20, spot.y + 20]
  const result = arrange(after, saved)
  expect(result.boxes).toHaveLength(6)
  for (const [i, a] of result.boxes.entries()) {
    for (const b of result.boxes.slice(i + 1)) {
      const covers =
        Math.abs(a.x - b.x) < after.size.width && Math.abs(a.y - b.y) < after.size.height
      expect(covers, `${a.key} covers ${b.key}`).toBe(false)
    }
  }
  expect(at(result, 'alone')).toEqual(saved.alone)
})

beforeEach(() => {
  const kept = new Map<string, string>()
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => kept.set(key, value),
    removeItem: (key: string) => kept.delete(key),
  })
})

test('places are kept for each environment', () => {
  save('one', { web: [1, 2] })
  expect(load('one')).toEqual({ web: [1, 2] })
  expect(load('two')).toBeUndefined()
  save('one', undefined)
  expect(load('one')).toBeUndefined()
})

test('broken or blocked storage gives the automatic map', () => {
  for (const bad of ['{', 'null', '[]', '7', '{"web":"x"}', '{"web":[1,null]}']) {
    localStorage.setItem('podnest-map one', bad)
    expect(load('one'), bad).toBeUndefined()
  }
  const blocked = () => {
    throw new Error('blocked')
  }
  vi.stubGlobal('localStorage', { getItem: blocked, setItem: blocked, removeItem: blocked })
  expect(load('one')).toBeUndefined()
  expect(() => save('one', { web: [1, 2] })).not.toThrow()
})
