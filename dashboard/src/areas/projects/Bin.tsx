import { api } from '../../api/client'
import type { BinItem } from '../../api/schema'
import { Button, Empty, Load, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { useRefresh } from './data'
import { Trail } from './tabs'

export default function Bin() {
  const bin = api.useQuery('get', '/bin', { params: { query: { limit: 100 } } })
  return (
    <div>
      <Trail steps={[{ to: '/projects', title: 'Projects' }]} />
      <Screen title="Bin">
        <p className="text-muted">What was deleted stays here for 7 days.</p>
        <Load query={bin}>
          {({ items, next }) =>
            items.length === 0 ? (
              <Empty>The bin is empty.</Empty>
            ) : (
              <>
                <Table items={items} />
                {next && <p className="text-muted">Only the first 100 are shown.</p>}
              </>
            )
          }
        </Load>
      </Screen>
    </div>
  )
}

function Table({ items }: { items: BinItem[] }) {
  const refresh = useRefresh()
  const restore = api.useMutation('post', '/bin/{id}/restore', {
    onSuccess: async (answer) => {
      offerUndo('It was taken out of the bin.', answer)
      await refresh()
    },
  })
  return (
    <>
      <Problem error={restore.error} />
      <div className="overflow-x-auto rounded-md border border-line bg-panel">
        <table className="w-full text-left">
          <thead className="text-muted">
            <tr>
              {['Name', 'Kind', 'Deleted', 'Gone for good'].map((title) => (
                <th key={title} scope="col" className="px-4 py-2 font-normal">
                  {title}
                </th>
              ))}
              <th scope="col">
                <span className="sr-only">Actions</span>
              </th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {items.map((item) => (
              <tr key={item.id}>
                <td className="px-4 py-2 break-words">{item.name}</td>
                <td className="px-4 py-2">{item.kind}</td>
                <td className="px-4 py-2">{time(item.deleted_at)}</td>
                <td className="px-4 py-2">{time(item.purged_at)}</td>
                <td className="px-4 py-2 text-right">
                  <Button
                    look="plain"
                    aria-label={`Restore ${item.name}`}
                    disabled={restore.isPending}
                    onClick={() => restore.mutate({ params: { path: { id: item.id } } })}
                  >
                    Restore
                  </Button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  )
}

const time = (at: number) =>
  new Date(at).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
