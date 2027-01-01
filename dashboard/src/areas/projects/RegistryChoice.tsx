import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { BaseImage, Connection } from '../../api/schema'
import { Button, Field, Load } from '../../ui'
import { Select, TextArea } from '../../ui/fields'
import { useConnections } from '../connections/data'
import { BASE_IMAGES } from './settings'
import { withVersion } from './versions'

/** So many fit without a second bar to scroll. */
const SHOWN = 12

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
  const [chosen, setChosen] = useState(saved ?? '')
  const usable = registriesOf(connections, teamId)
  if (usable.length === 0 && !saved) {
    return (
      <NoRegistry teamId={teamId}>A private image needs a connection to its registry.</NoRegistry>
    )
  }
  const known = usable.find((one) => one.id === chosen)
  return (
    <div className="flex min-w-0 flex-col gap-3">
      <Select
        label="Download it with"
        name="connection_id"
        value={chosen}
        onChange={(event) => setChosen(event.target.value)}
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
      {known && <Versions key={known.id} connectionId={known.id} />}
    </div>
  )
}

/** Helps to choose one of the versions that the registry has of the image typed above. */
function Versions({ connectionId }: { connectionId: string }) {
  const [image, setImage] = useState<string>()
  const [wanted, setWanted] = useState('')
  const field = (element: HTMLElement) =>
    element.closest('form')?.elements.namedItem('repo') as HTMLInputElement | null
  const query = api.useQuery(
    'get',
    '/connections/{id}/image-tags',
    { params: { path: { id: connectionId }, query: { image: image ?? '' } } },
    { enabled: Boolean(image), retry: false, refetchOnWindowFocus: false },
  )
  const choose = (element: HTMLElement, tag: string) => {
    const input = field(element)
    if (!input || !image) return
    // The page hears of it as if someone had typed it.
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(
      input,
      withVersion(image, tag),
    )
    input.dispatchEvent(new Event('input', { bubbles: true }))
    setImage(undefined)
  }
  if (!image)
    return (
      <div>
        <Button
          look="plain"
          onClick={(event) => {
            const input = field(event.currentTarget)
            if (input?.reportValidity()) setImage(input.value.trim())
          }}
        >
          Choose a version
        </Button>
      </div>
    )
  return (
    <Load query={query}>
      {({ tags }) => {
        const text = wanted.trim().toLowerCase()
        const found = tags.filter((tag) => tag.toLowerCase().includes(text))
        return (
          <div className="flex flex-col gap-3">
            {/* Without a name, so the form does not send it. */}
            <Field
              label="Find a version"
              value={wanted}
              autoCapitalize="none"
              autoComplete="off"
              onChange={(event) => setWanted(event.target.value)}
              onKeyDown={(event) => event.key === 'Enter' && event.preventDefault()}
            />
            {found.length === 0 ? (
              <p className="text-muted">The registry has no such version of this image.</p>
            ) : (
              <ul aria-label="Versions" className="flex flex-wrap gap-2">
                {found.slice(0, SHOWN).map((tag) => (
                  <li key={tag}>
                    <Button look="plain" onClick={(event) => choose(event.currentTarget, tag)}>
                      {tag}
                    </Button>
                  </li>
                ))}
              </ul>
            )}
            {found.length > SHOWN && (
              <p className="text-muted">
                And {found.length - SHOWN} more. Write a part of the version to find one.
              </p>
            )}
          </div>
        )
      }}
    </Load>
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
