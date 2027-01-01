import { Link } from '@tanstack/react-router'
import { Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { buttonLook, Empty, Load, Screen } from '../../ui'
import { useNow } from '../../ui/now'
import { type Column, Table, Tools } from '../../ui/Table'
import { AppTile } from '../notes/AppTile'
import { ago } from '../deploys/words'
import { type Database, nameOf, type Place, targetOf, useDatabases, usePlaces } from './data'
import { StateLabel } from './parts'
import { find, kindOf } from './words'

export default function Databases() {
  const databases = useDatabases()
  const places = usePlaces()
  const can = useCan()
  const mayAdd = places.data?.some((place) => can('databases.create', targetOf(place)))
  return (
    <Screen
      title="Databases"
      about="Where your apps keep their data."
      actions={
        mayAdd && (
          <Link to="/databases/new" className={buttonLook()}>
            <Plus size={16} />
            New database
          </Link>
        )
      }
    >
      <Load query={databases}>
        {(all) =>
          all.length === 0 ? (
            <Empty>
              There are no databases yet.
              {places.data?.length === 0 && (
                <>
                  {' '}
                  A database belongs to a project, so{' '}
                  <Link to="/projects" className="text-text underline">
                    create a project first
                  </Link>
                  .
                </>
              )}
              {mayAdd && (
                <>
                  {' '}
                  <Link to="/databases/new" className="text-text underline">
                    Create the first one
                  </Link>
                  .
                </>
              )}
            </Empty>
          ) : (
            <All databases={all} places={places.data ?? []} />
          )
        }
      </Load>
    </Screen>
  )
}

function All({ databases, places }: { databases: Database[]; places: Place[] }) {
  const [text, setText] = useState('')
  const now = useNow()
  return (
    <div className="flex flex-col gap-4">
      <Tools label="Find a database" text={text} find={setText} />
      <Table
        label="Databases"
        rows={find(databases, places, text)}
        id={({ id }) => id}
        empty="No database has this in its name, kind or project."
        columns={columnsOf(places, now)}
      />
    </div>
  )
}

function columnsOf(places: Place[], now: number): Column<Database>[] {
  return [
    {
      title: 'Name',
      cell: ({ id, name, database }) => (
        <span className="flex items-center gap-3">
          <AppTile id={id} size="small" of={[database.engine, 'database']} />
          <Link to="/databases/$serviceId" params={{ serviceId: id }} className="hover:underline">
            {name}
          </Link>
        </span>
      ),
    },
    { title: 'Kind', wideOnly: true, cell: kindOf },
    {
      title: 'Project',
      wideOnly: true,
      cell: (one) => {
        const place = places.find(({ environment }) => environment.id === one.environment_id)
        return <span className="text-muted">{place && nameOf(place)}</span>
      },
    },
    { title: 'State', cell: ({ database }) => <StateLabel state={database.state} /> },
    {
      title: 'Created',
      wideOnly: true,
      right: true,
      cell: ({ created_at }) => (
        <time
          dateTime={new Date(created_at).toISOString()}
          title={new Date(created_at).toLocaleString()}
          className="text-muted"
        >
          {ago(created_at, now)}
        </time>
      ),
    },
  ]
}
