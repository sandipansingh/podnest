import { expect, it } from 'vitest'
import { withVersion } from './versions'

it('changes only the version of an image', () => {
  for (const [image, expected] of [
    ['nginx', 'nginx:2'],
    ['nginx:1.29', 'nginx:2'],
    [' ghcr.io/acme/shop:1 ', 'ghcr.io/acme/shop:2'],
    ['registry.example.com:5000/shop', 'registry.example.com:5000/shop:2'],
    ['registry.example.com:5000/shop:1@sha256:00', 'registry.example.com:5000/shop:2'],
  ])
    expect(withVersion(image!, '2')).toBe(expected)
})
