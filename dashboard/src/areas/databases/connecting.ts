import { useQuery } from '@tanstack/react-query'
import { client } from '../../api/client'
import type { DatabasePart, DatabaseVariable, Service } from '../../api/schema'
import { readAll } from '../projects/data'

type Place = Pick<Service, 'environment_id' | 'server_id'>

/** What stands beside a service, on the same server. Only these reach each other by name. */
export const useBeside = ({ environment_id, server_id }: Place) =>
  useQuery({
    queryKey: ['get', '/services', 'reach', environment_id, server_id],
    queryFn: async () => {
      const services = await readAll(async (after) => {
        const query = { environment_id, limit: 100, after }
        const { data } = await client.GET('/services', { params: { query } })
        return data!
      })
      return services.filter((one) => one.server_id === server_id)
    },
  })

/** One with an address. A file such as SQLite has none, and apps get its folder instead. */
export const hasAddress = ({ kind, database }: Service) =>
  kind === 'database' && database?.is_file === false

/** Databases and one-click services take no address. */
export const canConnect = ({ kind }: Service) => kind === 'app' || kind === 'compose'

const PARTS = {
  url: 'Whole address',
  host: 'Host',
  port: 'Port',
  username: 'Username',
  password: 'Password',
  name: 'Database name',
} satisfies Record<DatabasePart, string>

export const partName = (part: DatabasePart) => PARTS[part]

/** What was ticked in the form, with the names that were typed. */
export function chosen(form: FormData, all: DatabaseVariable[]): DatabaseVariable[] {
  return all
    .filter(({ part }) => form.get(`gets-${part}`) === 'on')
    .map(({ part }) => ({ part, name: String(form.get(`name-${part}`) ?? '').trim() }))
}
