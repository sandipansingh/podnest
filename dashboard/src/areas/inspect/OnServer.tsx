import { useState } from 'react'
import { api } from '../../api/client'
import { Button, Load } from '../../ui'
import { clean } from '../logs/clean'
import { size } from './place'

/** What a server runs for the projects of the person, inside the server's page. */
export function OnServer({ serverId }: { serverId: string }) {
  // Asked only when it is wanted, because the server must be reached for it.
  const [open, setOpen] = useState(false)
  return (
    <section aria-labelledby="on-server" className="flex flex-col items-start gap-3">
      <h2 id="on-server" className="font-medium">
        Containers and images
      </h2>
      {open ? (
        <div className="flex w-full flex-col gap-6">
          <Containers serverId={serverId} />
          <Images serverId={serverId} />
        </div>
      ) : (
        <Button look="plain" onClick={() => setOpen(true)}>
          Show them
        </Button>
      )}
    </section>
  )
}

/** The names that people gave an image. Podnest adds one of its own for each version of an app. */
function namesOf(names: string[]) {
  if (names.length === 0) return 'Without a name'
  const known = names.filter((name) => !name.startsWith('podnest-app/'))
  return known.length > 0 ? known.map(clean).join(', ') : 'Built for an app'
}

const list = 'divide-y divide-line rounded-md border border-line bg-panel contain-inline-size'

function Containers({ serverId }: { serverId: string }) {
  const containers = api.useQuery('get', '/servers/{id}/containers', {
    params: { path: { id: serverId } },
  })
  return (
    <Load query={containers}>
      {({ items }) =>
        items.length === 0 ? (
          <p className="text-muted">No container of your projects is on this server.</p>
        ) : (
          <ul aria-label="Containers" className={list}>
            {items.map((container) => (
              <li key={container.id} className="flex flex-wrap gap-x-4 gap-y-1 px-4 py-2">
                <span className="font-mono wrap-anywhere">
                  {container.compose_name ?? container.name}
                </span>
                {container.service_name && (
                  <span className="wrap-anywhere">{container.service_name}</span>
                )}
                <span className="text-muted wrap-anywhere">{namesOf([container.image])}</span>
                <span className="ml-auto text-muted">{container.status}</span>
              </li>
            ))}
          </ul>
        )
      }
    </Load>
  )
}

function Images({ serverId }: { serverId: string }) {
  const images = api.useQuery('get', '/servers/{id}/images', {
    params: { path: { id: serverId } },
  })
  return (
    <Load query={images}>
      {({ items }) =>
        items.length === 0 ? (
          <p className="text-muted">No image of your projects is on this server.</p>
        ) : (
          <ul aria-label="Images" className={list}>
            {items.map(({ id, names, in_use, size_bytes }) => (
              <li key={id} className="flex flex-wrap gap-x-4 gap-y-1 px-4 py-2">
                <span className="font-mono wrap-anywhere">{namesOf(names)}</span>
                <span className="ml-auto text-muted">
                  {size(size_bytes)} · {in_use ? 'In use' : 'Not in use'}
                </span>
              </li>
            ))}
          </ul>
        )
      }
    </Load>
  )
}
