import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import type { BaseImage, Connection } from '../../api/schema'
import { Load } from '../../ui'
import { Select, TextArea } from '../../ui/fields'
import { useConnections } from '../connections/data'
import { BASE_IMAGES } from './settings'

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

const registriesOf = (connections: Connection[], teamId: string) =>
  connections.filter((one) => one.kind === 'registry' && one.team_id === teamId)

function NoRegistry({ teamId, children }: { teamId: string; children: string }) {
  const can = useCan()
  const mayConnect = can('connections.create', { team_id: teamId })
  return (
    <p className="text-muted">
      {children}{' '}
      {mayConnect ? (
        <Link to="/connections" className="underline">
          Add one
        </Link>
      ) : can('connections.read', { team_id: teamId }) ? (
        'An Owner of the team can add one.'
      ) : (
        'Your role cannot use the connections of this team. An Owner can choose one for you.'
      )}
    </p>
  )
}

function Choice({ teamId, saved, error, connections }: Props & { connections: Connection[] }) {
  const usable = registriesOf(connections, teamId)
  if (usable.length === 0 && !saved) {
    return (
      <NoRegistry teamId={teamId}>A private image needs a connection to its registry.</NoRegistry>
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

type BaseProps = { teamId: string; saved: BaseImage[] }

/** The private images that a Dockerfile may use, with one field for each connection. */
export function BaseImages(props: BaseProps) {
  return (
    <Load query={useConnections()}>{(all) => <BaseFields {...props} connections={all} />}</Load>
  )
}

function BaseFields({ teamId, saved, connections }: BaseProps & { connections: Connection[] }) {
  const usable = registriesOf(connections, teamId)
  const hidden = new Set(saved.map((one) => one.connection_id))
  for (const { id } of usable) hidden.delete(id)
  const fields = [
    ...usable.map(({ id, name }) => ({ id, label: `Private base images from ${name}` })),
    ...[...hidden].map((id) => ({
      id,
      label: 'Private base images from a connection that you cannot see',
    })),
  ]
  if (fields.length === 0) {
    return (
      <NoRegistry teamId={teamId}>
        A Dockerfile that starts from a private image needs a connection to its registry.
      </NoRegistry>
    )
  }
  return fields.map(({ id, label }) => (
    <TextArea
      key={id}
      label={label}
      name={BASE_IMAGES + id}
      rows={2}
      placeholder="ghcr.io/acme/base"
      defaultValue={saved
        .filter((one) => one.connection_id === id)
        .map((one) => one.image)
        .join('\n')}
      hint="One on each line, without a version. The Dockerfile gets no other private images, and such builds have no cache."
    />
  ))
}
