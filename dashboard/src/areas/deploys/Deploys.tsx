import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import type { Deploy } from '../../api/schema'
import { Load, Screen } from '../../ui'
import { Status } from '../../ui/Status'
import { type Column, Table } from '../../ui/Table'
import { AppTile } from '../notes/AppTile'
import { useDeploys, useService } from './data'
import { FilterBar } from './FilterBar'
import { filtersOf, searchOf } from './filters'
import { Commit, Older, Took, When } from './parts'
import { statusOf, summaryOf, troubleOf, waitOf } from './words'

const columns: Column<Deploy>[] = [
  { title: 'App', cell: (deploy) => <App deploy={deploy} /> },
  {
    title: 'Status',
    cell: (deploy) => {
      const { word, look } = statusOf(deploy)
      return <Status look={look}>{word}</Status>
    },
  },
  { title: 'Change', wideOnly: true, cell: (deploy) => <Change deploy={deploy} /> },
  {
    title: 'Took',
    right: true,
    wideOnly: true,
    cell: (deploy) => (
      <span className="whitespace-nowrap">
        <Took deploy={deploy} or={<span className="text-muted">–</span>} />
      </span>
    ),
  },
  {
    title: 'Started',
    right: true,
    wideOnly: true,
    cell: (deploy) => (
      <span className="whitespace-nowrap text-muted">
        <When at={deploy.created_at} />
      </span>
    ),
  },
]

/** The deploys of every app this person can see. */
export default function Deploys() {
  // In the address, so that they are still there after looking at a deploy.
  const filters = filtersOf(useSearch({ strict: false }))
  const navigate = useNavigate()
  const deploys = useDeploys(undefined, filters)
  const chosen = Object.keys(filters).length > 0
  return (
    <Screen title="Deploys" about="What was built and published lately, in every project">
      <FilterBar
        filters={filters}
        choose={(next) =>
          void navigate({ to: '/deploys', search: searchOf(next) as never, replace: true })
        }
      />
      <Load query={deploys}>
        {({ pages }) => (
          <>
            <Table
              label="Deploys"
              rows={pages.flatMap((page) => page.items)}
              id={(deploy) => deploy.id}
              empty={
                chosen
                  ? 'No deploys fit these filters.'
                  : 'There are no deploys yet. They show here when you deploy an app.'
              }
              columns={columns}
            />
            <Older deploys={deploys} />
          </>
        )}
      </Load>
    </Screen>
  )
}

function App({ deploy }: { deploy: Deploy }) {
  const app = useService(deploy.service_id).data
  return (
    <span className="flex items-center gap-3">
      <span className="max-md:hidden">
        <AppTile
          id={deploy.service_id}
          size="small"
          of={[app?.database?.engine, app?.source?.kind, app?.kind]}
        />
      </span>
      <Link
        to="/deploys/$deployId"
        params={{ deployId: deploy.id }}
        className="leading-snug hover:underline md:min-w-40"
      >
        {app?.name ?? 'App'}
        <span className="block text-[13px] font-normal text-muted">
          Deploy {deploy.number}
          <span className="md:hidden">
            {' '}
            · <When at={deploy.created_at} />
          </span>
        </span>
        {/* The column for it is left out on a phone. */}
        <span className="line-clamp-2 text-[13px] font-normal text-muted md:hidden">
          {waitOf(deploy) ?? summaryOf(deploy)}
        </span>
      </Link>
    </span>
  )
}

function Change({ deploy }: { deploy: Deploy }) {
  const trouble = troubleOf(deploy)
  const wait = waitOf(deploy)
  return (
    <div className="grid leading-snug">
      <p className="truncate">{summaryOf(deploy)}</p>
      <p className="truncate text-[13px] text-muted">
        {trouble && <span className="text-failed">{trouble}</span>}
        {wait}
        {(trouble || wait) && (deploy.commit_sha || deploy.branch) && ' · '}
        <Commit deploy={deploy} />
      </p>
    </div>
  )
}
