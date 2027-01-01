import { type Database, type Engine, nameOf, type Place } from './data'

/** What the server takes when nothing is chosen. */
const DEFAULT_MB = 1024

export function memoryText(mb = DEFAULT_MB) {
  const gb = mb / 1024
  return gb >= 1 && Number.isInteger(gb * 10) ? `${gb} GB` : `${mb} MB`
}

export function processorText(milli: number | undefined) {
  if (milli === undefined) return 'No limit'
  return milli === 1000 ? '1 core' : `${milli / 1000} cores`
}

export const kindOf = ({ database }: Database) => `${database.engine_name} ${database.version}`

/** What most people look for. The others follow by name. */
const FIRST = ['postgres', 'mysql', 'mariadb', 'mongodb', 'redis']

export function inOrder(engines: Engine[]) {
  const place = ({ id }: Engine) => (FIRST.includes(id) ? FIRST.indexOf(id) : FIRST.length)
  return engines.toSorted((a, b) => place(a) - place(b) || a.name.localeCompare(b.name))
}

/** The server puts the version it recommends first. */
export const versionsText = ([first = '', ...others]: string[]) =>
  others.length > 0 ? `${first} recommended, also ${others.join(', ')}` : `Version ${first}`

/** The commands that open a database on a person's own computer. Names can be there twice. */
export function ownComputer({ origin, protocol, hostname }: Location | URL, slug: string) {
  const here = ['localhost', '127.0.0.1', '[::1]'].includes(hostname)
  // The program refuses an address without encryption, unless somebody says so.
  const open = protocol === 'http:' && !here ? ' --allow-http' : ''
  return {
    signIn: `podnest login ${origin}${open}`,
    open: `podnest db ${slug}`,
    run: 'podnest dev',
  }
}

/** Finds by what a row of the list shows. */
export function find(all: Database[], places: Place[], text: string) {
  const wanted = text.trim().toLowerCase()
  return all.filter((one) => {
    const place = places.find(({ environment }) => environment.id === one.environment_id)
    return [one.name, kindOf(one), place ? nameOf(place) : ''].some((part) =>
      part.toLowerCase().includes(wanted),
    )
  })
}

/** What a person may want to set first, in the way that this kind writes it. */
const optionExamples: Record<string, string> = {
  postgres: 'max_connections = 300',
  mysql: 'max_connections = 300',
  mariadb: 'max_connections = 300',
  mongodb: 'storage.wiredTiger.engineConfig.cacheSizeGB = 0.5',
  clickhouse: 'profiles.default.max_threads = 4',
}

export const optionExample = (engine: string) => optionExamples[engine] ?? 'maxclients = 500'

/** What a database needs so that the data of one with a wrong image fits into it. */
export function newDatabaseWith(version?: string | null) {
  return version
    ? `with version ${version} and the same image`
    : 'with the version of its data, and an image that is made from the official one'
}
