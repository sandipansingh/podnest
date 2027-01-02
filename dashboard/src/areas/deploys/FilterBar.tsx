import { Button } from '../../ui'
import { useProjects } from '../projects/data'
import { useServers } from '../servers/data'
import { Filter } from '../teams/parts'
import type { Filters } from './filters'

/** Choices for the list of all deploys. Where there is only one project or server, it is no choice. */
export function FilterBar(props: { filters: Filters; choose: (filters: Filters) => void }) {
  const { filters, choose } = props
  const projects = useProjects().data ?? []
  const servers = useServers().data ?? []
  const set = (name: keyof Filters) => (event: { target: { value: string } }) => {
    const { [name]: _, ...others } = filters
    choose(event.target.value ? { ...others, [name]: event.target.value } : others)
  }
  return (
    <search aria-label="Filter the deploys" className="flex flex-wrap items-center gap-2">
      {(projects.length > 1 || filters.project_id) && (
        <Filter label="Project" value={filters.project_id ?? ''} onChange={set('project_id')}>
          <option value="">All projects</option>
          <Options of={projects} chosen={filters.project_id} />
        </Filter>
      )}
      {(servers.length > 1 || filters.server_id) && (
        <Filter label="Server" value={filters.server_id ?? ''} onChange={set('server_id')}>
          <option value="">All servers</option>
          <Options of={servers} chosen={filters.server_id} />
        </Filter>
      )}
      <Filter label="State" value={filters.state ?? ''} onChange={set('state')}>
        <option value="">All states</option>
        <option value="running">In progress</option>
        <option value="failed">Failed</option>
      </Filter>
      {Object.keys(filters).length > 0 && (
        <Button look="quiet" onClick={() => choose({})}>
          Clear
        </Button>
      )}
    </search>
  )
}

/** One that is gone, such as in an old link, is still shown as chosen. */
function Options({
  of,
  chosen,
}: {
  of: { id: string; name: string }[]
  chosen?: string | undefined
}) {
  return (
    <>
      {of.map(({ id, name }) => (
        <option key={id} value={id}>
          {name}
        </option>
      ))}
      {chosen && !of.some(({ id }) => id === chosen) && <option value={chosen}>Not found</option>}
    </>
  )
}
