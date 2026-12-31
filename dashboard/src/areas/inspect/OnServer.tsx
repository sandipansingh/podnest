import { api } from '../../api/client'
import type { Container, Image, ServerDetails } from '../../api/schema'
import { Load } from '../../ui'
import { Section } from '../../ui/Card'
import { Status } from '../../ui/Status'
import { type Column, Table } from '../../ui/Table'
import { clean } from '../logs/clean'
import { size } from './place'
import { stateOf } from './state'

/** What a server runs for the projects of the person. The server is asked when the tab opens. */
export default function OnServer({ server }: { server: ServerDetails }) {
  return (
    <>
      <Containers serverId={server.id} />
      <Images serverId={server.id} />
    </>
  )
}

/** The names that people gave an image. Podnest adds one of its own for each version of an app. */
function Names({ names }: { names: string[] }) {
  if (names.length === 0) return 'Without a name'
  const known = names.filter((name) => !name.startsWith('podnest-app/'))
  if (known.length === 0) return 'Built for an app'
  return <span className="font-mono wrap-anywhere">{known.map(clean).join(', ')}</span>
}

function State({ of }: { of: Container }) {
  const { look, word } = stateOf(of)
  return <Status look={look}>{word}</Status>
}

const containerColumns: Column<Container>[] = [
  {
    title: 'App',
    cell: (container) => {
      const { service_name, compose_name, name } = container
      return (
        <>
          {service_name}
          <p className={`font-mono ${service_name ? 'font-normal text-muted' : ''}`}>
            {compose_name ?? name}
          </p>
          <div className="mt-2 font-normal md:hidden">
            <State of={container} />
          </div>
        </>
      )
    },
  },
  {
    title: 'Image',
    wideOnly: true,
    cell: ({ image }) => (
      <span className="text-muted">
        <Names names={[image]} />
      </span>
    ),
  },
  { title: 'Status', wideOnly: true, cell: (container) => <State of={container} /> },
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
    cell: ({ names }) => <Names names={names} />,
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
