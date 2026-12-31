import { expect, test } from 'vitest'
import type { Provider } from '../../api/schema'
import { pathHelp } from './env-store'

const provider = (...help: string[]): Provider => ({
  kind: 'secret_stores',
  id: 'safe',
  name: 'Safe',
  experimental: true,
  fields: help.map((text, at) => ({
    id: `${at}`,
    name: `${at}`,
    help: text,
    required: true,
    secret: false,
  })),
})

test('the note of a path is what the provider says about paths', () => {
  const words = 'If empty, it is "secret". Paths then look like shop/production#KEY. Read only.'
  expect(pathHelp(provider('The address.', words))).toBe('Paths look like shop/production#KEY.')
  const scaleway = 'From the settings. A path is a folder and a name, such as shop/database-url.'
  expect(pathHelp(provider(scaleway))).toBe(
    'A path is a folder and a name, such as shop/database-url.',
  )
})

test('a provider that says nothing about paths gets a general note', () => {
  expect(pathHelp(provider('The address.'))).toBe('The place of the value, as the store writes it.')
  expect(pathHelp(undefined)).toBe('The place of the value, as the store writes it.')
})
