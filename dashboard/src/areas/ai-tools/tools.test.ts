import { expect, test } from 'vitest'
import { canConnect, choices, forApp } from './tools'

test('the settings of an AI app start podnest with the address, and no real key', () => {
  expect(JSON.parse(forApp('https://deploy.example.com'))).toEqual({
    mcpServers: {
      podnest: {
        command: 'podnest',
        args: ['mcp', 'https://deploy.example.com'],
        env: { PODNEST_API_KEY: 'your key for an AI' },
      },
    },
  })
})

test('podnest mcp refuses an address without encryption, except on this computer', () => {
  expect(canConnect('https://deploy.example.com')).toBe(true)
  expect(canConnect('http://localhost:3000')).toBe(true)
  expect(canConnect('http://127.0.0.1:3000')).toBe(true)
  expect(canConnect('http://[::1]:3000')).toBe(true)
  expect(canConnect('http://203.0.113.5:3000')).toBe(false)
  expect(canConnect('http://localhost.example.com')).toBe(false)
})

test('a saved action that this page does not know can still be taken away', () => {
  const names = choices(['volumes.delete', 'projects.delete']).map((choice) => choice.action)
  expect(names).toContain('volumes.delete')
  expect(names.filter((name) => name === 'projects.delete')).toHaveLength(1)
  expect(choices([]).map((choice) => choice.action)).not.toContain('volumes.delete')
})
