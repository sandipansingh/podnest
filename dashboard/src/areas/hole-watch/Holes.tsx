import { Link } from '@tanstack/react-router'
import { ChevronRight } from 'lucide-react'
import { api } from '../../api/client'
import type { Hole, HolesOfApp } from '../../api/schema'
import { Load } from '../../ui'
import { Facts } from '../../ui/Card'
import { type Look, Status } from '../../ui/Status'
import { type Column, Table } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { SidePanel } from '../../ui/Window'
import { Time } from './HoleWatch'
import { allOf, fixOf, stateOf } from './words'

const looks: Record<Hole['severity'], { look: Look; word: string }> = {
  critical: { look: 'failed', word: 'Critical' },
  high: { look: 'building', word: 'High' },
  medium: { look: 'asleep', word: 'Medium' },
  low: { look: 'asleep', word: 'Low' },
  unknown: { look: 'asleep', word: 'Not judged' },
}

const columns: Column<Hole>[] = [
  {
    title: 'Program',
    cell: ({ program, version, id }) => (
      <>
        <span className="font-mono text-[13px]">
          {program} {version}
        </span>
        <span className="block font-mono text-[13px] font-normal text-muted">{id}</span>
      </>
    ),
  },
  {
    title: 'How bad',
    cell: ({ severity }) => (
      <Status look={looks[severity].look} still>
        {looks[severity].word}
      </Status>
    ),
  },
  {
    title: 'Closed in',
    cell: ({ fixed_in }) =>
      fixed_in ? (
        <span className="font-mono text-[13px] wrap-anywhere">{fixed_in}</span>
      ) : (
        <span className="text-muted">No fix yet</span>
      ),
  },
]

/** The worst holes of one app, over the list. */
export function Holes({ serviceId, close }: { serviceId: string; close: () => void }) {
  const holes = api.useQuery(
    'get',
    '/services/{id}/holes',
    { params: { path: { id: serviceId } } },
    { retry: false },
  )
  const app = holes.data
  const state = app && stateOf(app)
  return (
    <SidePanel
      title={app?.name ?? 'Security holes'}
      icon={app && <Tile of={[app.kind]} size="large" />}
      status={
        state && (
          <Status look={state.look} still>
            {state.word}
          </Status>
        )
      }
      close={close}
    >
      <Load query={holes}>{(found) => <Details app={found} />}</Load>
    </SidePanel>
  )
}

function Details({ app }: { app: HolesOfApp }) {
  const all = allOf(app)
  return (
    <>
      <Facts
        facts={[
          { title: 'Project', value: `${app.project}, ${app.environment}` },
          { title: 'Fix ready', value: fixOf(app) },
          { title: 'Checked', value: app.problem ? '–' : <Time at={app.at} /> },
        ]}
      />
      <p className="text-muted">{adviceOf(app)}</p>
      {app.worst.length > 0 && (
        <Table
          label="The worst holes"
          rows={app.worst}
          id={(hole) => `${hole.id} ${hole.program} ${hole.version}`}
          columns={columns}
          empty=""
        />
      )}
      {all > app.worst.length && (
        <p className="text-muted">
          These are the {app.worst.length} worst of {all}.
        </p>
      )}
      <PageOf app={app} />
    </>
  )
}

function adviceOf(app: HolesOfApp): string {
  if (app.problem) return app.problem
  if (!app.known) {
    return 'The scanner knows none of the programs in this image, so it cannot tell whether they have holes.'
  }
  if (allOf(app) === 0) return 'No hole is known in the programs of this image.'
  if (app.fixable === 0)
    return 'No newer version closes any of them yet, so there is nothing to do.'
  return app.kind === 'app'
    ? 'Update these programs or the base image, and deploy again. The next check sees it.'
    : 'Change to a newer version of its image. The next check sees it.'
}

const link = 'group inline-flex items-center gap-1 self-start font-medium hover:underline'

function PageOf({ app }: { app: HolesOfApp }) {
  const go = <ChevronRight size={16} className="transition-transform group-hover:translate-x-0.5" />
  if (app.kind === 'app') {
    return (
      <Link
        to="/projects/$projectId/apps/$serviceId"
        params={{ projectId: app.project_id, serviceId: app.service_id }}
        className={link}
      >
        Open the app {go}
      </Link>
    )
  }
  if (app.kind === 'database') {
    return (
      <Link to="/databases/$serviceId" params={{ serviceId: app.service_id }} className={link}>
        Open the database {go}
      </Link>
    )
  }
  return (
    <Link to="/projects/$projectId" params={{ projectId: app.project_id }} className={link}>
      Open the project {go}
    </Link>
  )
}
