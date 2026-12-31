import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import type { Connection } from '../../api/schema'
import { Load } from '../../ui'
import { Select } from '../../ui/fields'
import { useConnections } from '../connections/data'

type Props = {
  teamId: string
  /** The connection the app has now. */
  saved?: string | null
  error: unknown
}

/** Chooses the connection that downloads a private image. */
export function RegistryChoice(props: Props) {
  // Until the list is there, the form has no such field, and what is saved stays.
  return <Load query={useConnections()}>{(all) => <Choice {...props} connections={all} />}</Load>
}

function Choice({ teamId, saved, error, connections }: Props & { connections: Connection[] }) {
  const mayConnect = useCan()('connections.create', { team_id: teamId })
  const usable = connections.filter((one) => one.kind === 'registry' && one.team_id === teamId)
  if (usable.length === 0 && !saved) {
    return (
      <p className="text-muted">
        A private image needs a connection to its registry.{' '}
        {mayConnect ? (
          <Link to="/connections" className="underline">
            Add one
          </Link>
        ) : (
          'An Owner of the team can add one.'
        )}
      </p>
    )
  }
  return (
    <Select
      label="Download it with"
      name="connection_id"
      defaultValue={saved ?? ''}
      hint="A private image needs a connection to its own registry."
      error={error}
    >
      <option value="">None, the image is public</option>
      {saved && !usable.some((one) => one.id === saved) && (
        <option value={saved}>A connection that you cannot see</option>
      )}
      {usable.map((one) => (
        <option key={one.id} value={one.id}>
          {one.name}
        </option>
      ))}
    </Select>
  )
}
