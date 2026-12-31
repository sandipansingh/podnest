import { expect, test } from 'vitest'
import type { Me } from '../../api/schema'
import { closedTeams } from './CodesNeeded'

test('names each team once, and only those that need codes', () => {
  const team = (name: string, needs_two_factor: boolean) => ({
    id: name,
    name,
    role: 'Member',
    permissions: [],
    needs_two_factor,
  })
  const teams = [team('Acme', true), team('Acme', true), team('Home', false), team('Lab', true)]
  const me: Me = { id: 'usr_1', email: 'a@example.com', name: 'A', two_factor: false, teams }
  expect(closedTeams(me)).toEqual(['Acme', 'Lab'])
})
