export type Filters = { project_id?: string; server_id?: string; state?: 'running' | 'failed' }

const text = (value: unknown) => (typeof value === 'string' && value) || undefined

/** What the address of the page asks for. Anything else in it is left out. */
export function filtersOf(search: Record<string, unknown>): Filters {
  const [project_id, server_id] = [text(search.project), text(search.server)]
  const state = search.state === 'running' || search.state === 'failed' ? search.state : undefined
  return {
    ...(project_id && { project_id }),
    ...(server_id && { server_id }),
    ...(state && { state }),
  }
}

/** The other way around, for the address. */
export const searchOf = ({ project_id, server_id, state }: Filters) => ({
  ...(project_id && { project: project_id }),
  ...(server_id && { server: server_id }),
  ...(state && { state }),
})
