import { expect, test } from 'vitest'
import type { CloudChoices, CloudServerSize } from '../../api/schema'
import { describeSize, newOrderKey, offersAt, priceOf } from './order'

const size = (id: string, offers: CloudServerSize['offers']): CloudServerSize => ({
  id,
  name: id,
  cpus: 2,
  memory_mb: 4096,
  disk_gb: 40,
  arm: false,
  offers,
})

const choices: CloudChoices = {
  locations: [],
  images: [],
  sizes: [
    size('unknown', [{ location: 'fsn', monthly_price: null }]),
    size('large', [{ location: 'fsn', monthly_price: '10.59 EUR' }]),
    size('small', [
      { location: 'fsn', monthly_price: '3.79 EUR' },
      { location: 'ash', monthly_price: '4.59 USD' },
    ]),
  ],
}

test('only what can be ordered at a location is shown, the cheapest first', () => {
  expect(offersAt(choices, 'fsn').map(({ size: { id }, price }) => [id, price])).toEqual([
    ['small', '3.79 EUR'],
    ['large', '10.59 EUR'],
    ['unknown', null],
  ])
  expect(offersAt(choices, 'ash').map(({ price }) => price)).toEqual(['4.59 USD'])
  expect(offersAt(choices, 'moon')).toEqual([])
})

test('a price that is not known is never shown as free', () => {
  expect(priceOf('3.79 EUR')).toBe('3.79 EUR a month, without tax')
  expect(priceOf(null)).toContain('not known')
})

test('a size is described in words', () => {
  const small = size('small', [])
  expect(describeSize(small)).toBe('2 CPUs, 4 GB memory, 40 GB disk')
  expect(describeSize({ ...small, cpus: 1, memory_mb: 512, arm: true })).toBe(
    '1 CPU, 512 MB memory, 40 GB disk, ARM',
  )
  expect(describeSize({ ...small, memory_mb: 1536 })).toContain('1.5 GB memory')
})

test('every order has its own key', () => {
  expect(newOrderKey()).toMatch(/^[0-9a-f]{32}$/)
  expect(newOrderKey()).not.toBe(newOrderKey())
})
