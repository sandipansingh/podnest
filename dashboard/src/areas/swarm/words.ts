import type { Swarm } from '../../api/schema'

/** How many copies of each service work on a server, such as "2 web, 1 store". */
export function copiesOn({ answers, copies }: Swarm['servers'][number]) {
  if (!answers) return 'Does not answer'
  const count = new Map<string, number>()
  for (const { service, state } of copies) {
    if (state === 'running') count.set(service, (count.get(service) ?? 0) + 1)
  }
  if (count.size === 0) return 'Nothing runs here'
  return [...count].map(([service, times]) => `${times} ${service}`).join(', ')
}

/** What a person should know now, if the last deploy and the switch are not the same. */
export function waitsFor({ on, servers }: Swarm) {
  if (on && servers.length === 0) return 'The next deploy puts it on the Docker Swarm.'
  if (!on && servers.length > 0) return 'The next deploy takes it off the Docker Swarm.'
}
