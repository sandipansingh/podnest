import type { Deploy, Service, Template, TemplateVariable } from '../../api/schema'

/** What a template asks for on the server, for the person who installs it. */
const NEEDS: Record<string, string> = {
  ports: 'Opens ports on the server that anyone can reach',
  docker_socket: 'Controls Docker, and with it the whole server',
  privileged: 'Has full power over the server',
  host_network: 'Uses the network of the server directly',
  host_pid: 'Sees every program on the server',
  host_path: 'Reads or changes folders of the server',
  devices: 'Uses devices of the server',
  cap_add: 'Gets extra rights on the server',
  gpu: 'Needs a graphics card',
}

export const needText = (need: string) => NEEDS[need] ?? need

/** The same rules as the search of the API, but without waiting for it. */
export function find(all: Template[], words: string, category: string): Template[] {
  const wanted = words.toLowerCase().split(/\s+/).filter(Boolean)
  return all
    .filter((one) => !category || one.category === category)
    .filter(({ slug, name, description, tags }) => {
      const text = [slug, name, description, ...tags].join(' ').toLowerCase()
      return wanted.every((word) => text.includes(word))
    })
    .toSorted((a, b) => a.name.localeCompare(b.name))
}

export const categoriesOf = (all: Template[]) =>
  [...new Set(all.map((one) => one.category).filter(Boolean))].toSorted((a, b) =>
    a.localeCompare(b),
  )

/** Only what the person filled in or changed. Podnest knows the defaults. */
export function valuesOf(asked: TemplateVariable[], form: FormData): Record<string, string> {
  const filled = asked.map(({ name, default: given }) => {
    const value = form.get(`var ${name}`)
    return [name, typeof value === 'string' ? value : '', given ?? ''] as const
  })
  return Object.fromEntries(
    filled.filter(([, value, given]) => value !== given).map(([name, value]) => [name, value]),
  )
}

/** Only for links to pages, and never for something like `javascript:`. */
export const webAddress = (text: string | null | undefined) =>
  text && /^https?:\/\//i.test(text) ? text : undefined

type Settings = { template?: string; update?: object; stopped?: boolean }

const settingsOf = (service: Service) => (service.settings ?? {}) as Settings

export const templateOf = (service: Service) => settingsOf(service).template ?? ''

export const isStopped = (service: Service) => settingsOf(service).stopped === true

export type State = { word: string; look: 'live' | 'building' | 'failed' | 'asleep'; busy: boolean }

/** What a person sees first about an installed service. */
export function stateOf(service: Service, newest: Deploy | undefined): State {
  const runs = Boolean(service.live_deploy_id)
  const waiting = newest && !['ready', 'failed', 'canceled'].includes(newest.state)
  // The version is ready before it goes live, and is looked at once more in between.
  const between = newest?.state === 'ready' && newest.id !== service.live_deploy_id
  if (settingsOf(service).update && !waiting && !between) {
    return { word: 'Going back', look: 'building', busy: true }
  }
  if (waiting || between || !newest) {
    return { word: runs ? 'Updating' : 'Installing', look: 'building', busy: true }
  }
  if (runs && isStopped(service)) return { word: 'Stopped', look: 'asleep', busy: false }
  if (runs) return { word: 'Running', look: 'live', busy: false }
  return { word: 'Not running', look: 'failed', busy: false }
}
