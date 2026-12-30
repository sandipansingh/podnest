import { api } from '../../api/client'
import { Empty, Load, Screen } from '../../ui'

/** Shows "Planned" by itself as long as the server answers that the route is not built. */
export default function Backups() {
  const backups = api.useQuery('get', '/backups')
  return (
    <Screen title="Backups">
      <Load query={backups}>
        {({ items }) =>
          items.length === 0 ? (
            <Empty>There are no backups yet.</Empty>
          ) : (
            <p>
              {items.length} backups. The screen for them is not built yet, use the API until then.
            </p>
          )
        }
      </Load>
    </Screen>
  )
}
