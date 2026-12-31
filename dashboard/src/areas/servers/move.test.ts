import { expect, test } from 'vitest'
import type { Server } from '../../api/schema'
import { canTake, inSentence, targetsFor } from './move'

const server = (id: string, team_id: string | null, status = 'online') =>
  ({ id, team_id, status }) as Server

test('a service only goes to another server that its team can use', () => {
  const all = [server('here', 'a'), server('own', 'a'), server('shared', null), server('b', 'b')]
  expect(targetsFor(all, 'here', 'a').map(({ id }) => id)).toEqual(['own', 'shared'])
})

test('only a server that answers can take a service', () => {
  expect(
    ['online', 'ok', 'offline', 'waiting'].map((one) => canTake(server('x', null, one))),
  ).toEqual([true, true, false, false])
})

test("Podnest's own server is named in lower case inside a sentence, others stay as they are", () => {
  expect(['This server', 'Berlin'].map(inSentence)).toEqual(['this server', 'Berlin'])
})
