import { expect, test } from 'vitest'
import { zoneNames, zoneName } from './zones'

test('renamed places have the name of today', () => {
  expect(zoneName('Asia/Calcutta')).toBe('Asia/Kolkata')
  expect(zoneName('Europe/Berlin')).toBe('Europe/Berlin')
  const all = zoneNames()
  expect(all[0]).toBe('UTC')
  expect(all).toContain('Asia/Kolkata')
  expect(all).not.toContain('Asia/Calcutta')
  expect(new Set(all).size).toBe(all.length)
})
