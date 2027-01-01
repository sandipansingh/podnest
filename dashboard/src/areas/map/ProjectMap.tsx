import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import { useMemo, useState } from 'react'
import type { Project } from '../../api/schema'
import { Empty } from '../../ui'
import { Section } from '../../ui/Card'
import { Status } from '../../ui/Status'
import { type Column, Table, Tools } from '../../ui/Table'
import { AppTile } from '../notes/AppTile'
import { Activity } from './Activity'
import { Drawing } from './Drawing'
import { filter, type Item, type Place } from './facts'
import { ItemPanel } from './ItemPanel'
import { markOf, type More, stateOf, useMore } from './more'

/** From here on, people search instead of look. */
const MANY = 12

/** One environment: its map, the same as a table, and what is opened in a panel over both. */
export default function ProjectMap({ project, place }: { project: Project; place: Place }) {
  const { open } = useSearch({ strict: false }) as { open?: string }
  const navigate = useNavigate()
  const [text, setText] = useState('')
  const shown = useMemo(() => filter(place.items, text), [place, text])
  const { of, deploys } = useMore(project.id)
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
          <div
            className={`relative -mx-6 max-md:hidden ${place.items.length >= MANY ? 'border-t border-line' : '-mt-6'}`}
          >
            {/* What a search finds stands close together, so nobody moves it there. */}
            <Drawing
              key={text.trim() ? 'found' : 'all'}
              name={place.name}
              items={shown}
              more={of}
              {...(!text.trim() && { environment: place.id })}
              {...(open && { open })}
            />
            <div className="absolute inset-y-4 right-4 w-60 max-[90rem]:hidden">
              <Activity deploys={deploys} items={place.items} />
            </div>
          </div>
          <Section title="Services">
            <Table
              label={`Services in ${place.name}`}
              rows={shown}
              id={(item) => item.id}
              columns={columns(of)}
              empty=""
            />
          </Section>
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

const columns = (more: (id: string) => More): Column<Item>[] => [
  {
    title: 'Service',
    cell: (item) => (
      <span className="flex items-center gap-3">
        <AppTile id={item.id} size="small" of={markOf(item, more(item.id))} />
        {item.to ? (
          <Link to={item.to} className="font-semibold hover:underline">
            {item.name}
          </Link>
        ) : (
          item.name
        )}
      </span>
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
    cell: (item) => {
      const state = stateOf(item, more(item.id))
      return state && <Status look={state.look}>{state.word}</Status>
    },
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
