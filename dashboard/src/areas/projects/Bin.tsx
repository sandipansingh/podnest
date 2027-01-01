import { GitBranch, HardDrive, RotateCcw } from 'lucide-react'
import { api } from '../../api/client'
import type { BinItem } from '../../api/schema'
import { Button, Load, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { type Column, Table } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { useRefresh } from './data'
import { Time } from './parts'
import { Trail } from './tabs'
import { waitsFor } from './words'

export default function Bin() {
  const bin = api.useQuery('get', '/bin', { params: { query: { limit: 100 } } })
  return (
    <div>
      <Trail steps={[{ to: '/projects', title: 'Projects' }]} />
      <Screen title="Bin" about="What was deleted stays here for 7 days.">
        <Load query={bin}>
          {({ items, next }) => (
            <>
              <Items items={items} />
              {next && <p className="text-muted">Only the first 100 are shown.</p>}
            </>
          )}
        </Load>
      </Screen>
    </div>
  )
}

const KINDS: Record<string, string> = {
  project: 'Project',
  environment: 'Environment',
  service: 'App or database',
  volume: 'Volume',
}

/** Only an environment and a volume need a mark that `Tile` has not. */
function Mark({ kind, name }: { kind: string; name: string }) {
  const Icon = kind === 'environment' ? GitBranch : kind === 'volume' ? HardDrive : undefined
  if (!Icon) return <Tile size="small" of={[kind]} {...(kind === 'project' && { name })} />
  return (
    <span className="grid size-8 shrink-0 place-items-center rounded-md border border-line-strong/60 bg-selected bg-linear-to-b from-text/5 to-transparent">
      <Icon size={16} className="text-muted" />
    </span>
  )
}

const COLUMNS: Column<BinItem>[] = [
  {
    title: 'Name',
    cell: ({ kind, name, purged_at, first }) => (
      <span className="flex items-center gap-3">
        <Mark kind={kind} name={name} />
        <span className="min-w-0">
          {name}
          {first && <span className="block font-normal text-muted">{waitsFor(first)}</span>}
          <span className="block font-normal text-muted md:hidden">
            Gone <Time at={purged_at} />
          </span>
        </span>
      </span>
    ),
  },
  { title: 'Kind', wideOnly: true, cell: ({ kind }) => KINDS[kind] ?? kind },
  { title: 'Deleted', wideOnly: true, cell: (item) => <Time at={item.deleted_at} /> },
  { title: 'Gone for good', wideOnly: true, cell: (item) => <Time at={item.purged_at} /> },
]

function Items({ items }: { items: BinItem[] }) {
  const refresh = useRefresh()
  const restore = api.useMutation('post', '/bin/{id}/restore', {
    onSuccess: async (answer) => {
      offerUndo('It was taken out of the bin.', answer)
      await refresh()
    },
  })
  const buttons = (item: BinItem) => {
    const { first } = item
    // Without a name, this person may not restore it.
    if (first && !first.name) return null
    const { id, name } = first ?? item
    return (
      <Button
        look="plain"
        aria-label={first ? `Restore ${name} first, for ${item.name}` : `Restore ${name}`}
        disabled={restore.isPending}
        onClick={() => restore.mutate({ params: { path: { id } } })}
      >
        <RotateCcw size={16} />
        {first ? `Restore ${name} first` : 'Restore'}
      </Button>
    )
  }
  return (
    <>
      <Problem error={restore.error} />
      <Table
        label="Bin"
        rows={items}
        id={(item) => item.id}
        empty="The bin is empty."
        columns={COLUMNS}
        actions={buttons}
        actionsStay
      />
    </>
  )
}
