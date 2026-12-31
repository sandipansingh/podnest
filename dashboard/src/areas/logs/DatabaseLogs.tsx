import { useCan } from '../../api/access'
import { Empty } from '../../ui'
import { type Database, type Place, targetOf } from '../databases/data'
import { LiveLog } from './LiveLog'

export default function DatabaseLogs(props: { database: Database; place: Place | undefined }) {
  const { database, place } = props
  const can = useCan()
  if (place && !can('databases.update', targetOf(place))) {
    return (
      <Empty>
        The log can hold data from the database. So only people who may change the database can read
        it.
      </Empty>
    )
  }
  return (
    <div className="flex flex-col gap-3">
      <LiveLog of={{ service: database.id }} name={database.slug} />
      <p className="text-muted">
        The password of the database is hidden here. Data from queries that failed is not.
      </p>
    </div>
  )
}
