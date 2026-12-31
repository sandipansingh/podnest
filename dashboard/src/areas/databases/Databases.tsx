import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { Empty, Load, Screen } from '../../ui'
import { nameOf, targetOf, useDatabases, usePlaces } from './data'
import { linkButton, StateLabel } from './parts'

export default function Databases() {
  const databases = useDatabases()
  const places = usePlaces()
  const can = useCan()
  const mayAdd = places.data?.some((place) => can('databases.create', targetOf(place)))
  return (
    <Screen
      title="Databases"
      actions={
        mayAdd && (
          <Link to="/databases/new" className={linkButton}>
            New database
          </Link>
        )
      }
    >
      <Load query={databases}>
        {(all) =>
          all.length === 0 ? (
            <Empty>There are no databases yet.</Empty>
          ) : (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {all.map(({ id, name, environment_id, database }) => {
                const place = places.data?.find((one) => one.environment.id === environment_id)
                return (
                  <li
                    key={id}
                    className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-4 py-3"
                  >
                    <div className="min-w-0">
                      <Link
                        to="/databases/$serviceId"
                        params={{ serviceId: id }}
                        className="font-medium break-words hover:underline"
                      >
                        {name}
                      </Link>
                      <p className="text-muted">
                        {database.engine_name} {database.version}
                        {place && ` · ${nameOf(place)}`}
                      </p>
                    </div>
                    <StateLabel state={database.state} />
                  </li>
                )
              })}
            </ul>
          )
        }
      </Load>
    </Screen>
  )
}
