import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import { useMemo, useState } from 'react'
import type { Project } from '../../api/schema'
import { Empty } from '../../ui'
import { Status } from '../../ui/Status'
import { type Column, Table, Tools } from '../../ui/Table'
import { Drawing } from './Drawing'
import { filter, type Item, type Place } from './facts'
import { ItemPanel } from './ItemPanel'

/** From here on, people search instead of look. */
const MANY = 6

/** One environment: its map, the same as a table, and what is opened in a panel over both. */
export default function ProjectMap({ project, place }: { project: Project; place: Place }) {
  const { open } = useSearch({ strict: false }) as { open?: string }
  const navigate = useNavigate()
  const [text, setText] = useState('')
  const shown = useMemo(() => filter(place.items, text), [place, text])
  const opened = place.items.find((item) => item.id === open)
  if (place.items.length === 0) return <Empty>Nothing runs here yet.</Empty>
  return (
    <>
      {place.items.length >= MANY && <Tools label="Find" text={text} find={setText} />}
      <output className="sr-only">{text.trim() && `${shown.length} found`}</output>
      {shown.length === 0 ? (
        <Empty>Nothing matches “{text.trim()}”.</Empty>
      ) : (
        <>
          <Drawing name={place.name} items={shown} {...(open && { open })} />
          <Table
            label={`Services in ${place.name}`}
            rows={shown}
            id={(item) => item.id}
            columns={columns}
            empty=""
          />
        </>
      )}
      {opened && (
        <ItemPanel
          key={opened.id}
          item={opened}
          project={project}
          close={() =>
            void navigate({
              to: '.',
              search: (now: object) => ({ ...now, open: undefined }),
            })
          }
        />
      )}
    </>
  )
}

const columns: Column<Item>[] = [
  {
    title: 'Service',
    cell: (item) =>
      item.to ? (
        <Link to={item.to} className="hover:underline">
          {item.name}
        </Link>
      ) : (
        item.name
      ),
  },
  { title: 'Kind', wideOnly: true, cell: (item) => item.what },
  {
    title: 'Domains',
    wideOnly: true,
    cell: ({ domains }) => (
      <Lines>
        {domains.map(
          ({ name, status, redirectTo }) =>
            `${name}${redirectTo ? ` sends visitors to ${redirectTo}` : ''} (${status})`,
        )}
      </Lines>
    ),
  },
  {
    title: 'Connected to',
    wideOnly: true,
    cell: ({ uses }) => (
      <Lines>
        {uses.map(
          ({ name, envVars, elsewhere }) =>
            `${name}${elsewhere ? ` in ${elsewhere}` : ''} through ${envVars.join(', ')}`,
        )}
      </Lines>
    ),
  },
  {
    title: 'Status',
    cell: ({ status }) =>
      status && (
        <Status quiet look={status.look}>
          {status.word}
        </Status>
      ),
  },
]

const Lines = ({ children }: { children: string[] }) =>
  children.length > 0 && (
    <ul className="wrap-anywhere text-muted">
      {children.map((line) => (
        <li key={line}>{line}</li>
      ))}
    </ul>
  )
