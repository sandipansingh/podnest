import { expect, test } from 'vitest'
import type { Server } from '../../api/schema'
import { serverOf } from './runs-on'

const server = (id: string) => ({ id, name: id }) as Server

test('the server is only worth a line when there are several', () => {
  const all = [server('srv_local'), server('srv_b')]
  expect(serverOf(all, 'srv_b')).toBe(all[1])
  expect(serverOf([all[0]!], 'srv_local')).toBeUndefined()
  expect(serverOf(undefined, 'srv_local')).toBeUndefined()
  // One that this person may not see.
  expect(serverOf(all, 'srv_c')).toBeUndefined()
})
