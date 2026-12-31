import { expect, test } from 'vitest'
import type { Member } from '../../api/schema'
import { byPerson } from './people'

const member = (id: string, name: string, project_id?: string): Member => ({
  id,
  name,
  project_id,
  user_id: `usr_${name}`,
  email: `${name.toLowerCase()}@example.com`,
  role_id: 'role_member',
  team_id: 'team_1',
})

test('someone with several roles is one person', () => {
  const people = byPerson([
    member('mbr_1', 'Bob', 'prj_1'),
    member('mbr_2', 'Ada'),
    member('mbr_3', 'Bob'),
  ])
  expect(people.map((person) => person.name)).toEqual(['Ada', 'Bob'])
  // The role for the whole team comes first.
  expect(people[1]?.roles.map((role) => role.id)).toEqual(['mbr_3', 'mbr_1'])
})
