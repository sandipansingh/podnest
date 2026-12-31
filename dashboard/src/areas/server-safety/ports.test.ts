import { expect, test } from 'vitest'
import { readPorts, writePorts } from './ports'

test('ports are read the way people write them', () => {
  expect(readPorts('')).toEqual([])
  expect(readPorts('5432, 51820/udp  25/TCP')).toEqual([
    { port: 5432, protocol: 'tcp' },
    { port: 51820, protocol: 'udp' },
    { port: 25, protocol: 'tcp' },
  ])
})

test('what is no port is refused', () => {
  for (const text of ['0', '65536', 'ssh', '80/icmp', '8000-8010', '-1']) {
    expect(readPorts(text), text).toBeNull()
  }
})

test('written ports can be read again', () => {
  const ports = [{ port: 51820, protocol: 'udp' as const }]
  expect(readPorts(writePorts(ports))).toEqual(ports)
})
