import { useState } from 'react'
import { api } from '../../api/client'
import type { Container, Image } from '../../api/schema'
import { Button, Load } from '../../ui'
import { Section } from '../../ui/Card'
import { type Look, Status } from '../../ui/Status'
import { type Column, List, Row, Table } from '../../ui/Table'
import { clean } from '../logs/clean'
import { size } from './place'

/** What a server runs for the projects of the person, inside the server's page. */
export function OnServer({ serverId }: { serverId: string }) {
  // Asked only when it is wanted, because the server must be reached for it.
  const [open, setOpen] = useState(false)
  if (open) {
    return (
      <>
        <Containers serverId={serverId} />
        <Images serverId={serverId} />
      </>
    )
  }
  return (
    <Section title="Containers and images">
      <List>
        <Row title="What this server runs for your projects" about="Podnest asks the server now.">
          <Button look="plain" onClick={() => setOpen(true)}>
            Show them
          </Button>
        </Row>
      </List>
    </Section>
  )
}

/** The names that people gave an image. Podnest adds one of its own for each version of an app. */
function namesOf(names: string[]) {
  if (names.length === 0) return 'Without a name'
  const known = names.filter((name) => !name.startsWith('podnest-app/'))
  return known.length > 0 ? known.map(clean).join(', ') : 'Built for an app'
}

/** Docker ends a container that somebody stopped with 137 or 143, so those are no failures. */
const stateOf = ({ running, status }: Container): Look => {
  if (/unhealthy|Restarting|Exited \((?!(0|137|143)\))/.test(status)) return 'failed'
  return running ? 'live' : 'asleep'
}

const containerColumns: Column<Container>[] = [
  {
    title: 'Container',
    cell: ({ compose_name, name }) => <span className="font-mono">{compose_name ?? name}</span>,
  },
  { title: 'App', wideOnly: true, cell: ({ service_name }) => service_name ?? '' },
  {
    title: 'Image',
    wideOnly: true,
    cell: ({ image }) => (
      <span className="font-mono text-muted wrap-anywhere">{namesOf([image])}</span>
    ),
  },
  {
    title: 'Status',
    cell: (container) => (
      <Status look={stateOf(container)} quiet>
        {container.status}
      </Status>
    ),
  },
]

function Containers({ serverId }: { serverId: string }) {
  const containers = api.useQuery('get', '/servers/{id}/containers', {
    params: { path: { id: serverId } },
  })
  return (
    <Section title="Containers" about="What runs here for your projects.">
      <Load query={containers}>
        {({ items }) => (
          <Table
            label="Containers"
            rows={items}
            id={({ id }) => id}
            columns={containerColumns}
            empty="No container of your projects is on this server."
          />
        )}
      </Load>
    </Section>
  )
}

const imageColumns: Column<Image>[] = [
  {
    title: 'Image',
    cell: ({ names }) => <span className="font-mono">{namesOf(names)}</span>,
  },
  { title: 'Used', wideOnly: true, cell: ({ in_use }) => (in_use ? 'In use' : 'Not in use') },
  {
    title: 'Size',
    right: true,
    cell: ({ size_bytes }) => <span className="whitespace-nowrap">{size(size_bytes)}</span>,
  },
]

function Images({ serverId }: { serverId: string }) {
  const images = api.useQuery('get', '/servers/{id}/images', {
    params: { path: { id: serverId } },
  })
  return (
    <Section title="Images" about="What the containers were made from.">
      <Load query={images}>
        {({ items }) => (
          <Table
            label="Images"
            rows={items}
            id={({ id }) => id}
            columns={imageColumns}
            empty="No image of your projects is on this server."
          />
        )}
      </Load>
    </Section>
  )
}
