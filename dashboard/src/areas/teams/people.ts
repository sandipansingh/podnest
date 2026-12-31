import type { Member } from '../../api/schema'

export type Person = { user_id: string; name: string; email: string; roles: Member[] }

/** One entry for each person, by name. The API gives one for each role. */
export function byPerson(members: Member[]): Person[] {
  const people = new Map<string, Person>()
  for (const member of members) {
    const { user_id, name, email } = member
    const person = people.get(user_id) ?? { user_id, name, email, roles: [] }
    person.roles.push(member)
    people.set(user_id, person)
  }
  for (const person of people.values()) {
    person.roles.sort((a, b) => Number(Boolean(a.project_id)) - Number(Boolean(b.project_id)))
  }
  return [...people.values()].toSorted((a, b) => a.name.localeCompare(b.name))
}
