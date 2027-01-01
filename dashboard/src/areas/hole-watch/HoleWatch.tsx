import { Link, useNavigate, useParams } from '@tanstack/react-router'
import { ShieldAlert } from 'lucide-react'
import { useState } from 'react'
import { api } from '../../api/client'
import type { CheckedApp } from '../../api/schema'
import { Load, Panel, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { type Column, Table, Tools } from '../../ui/Table'
import { AppTile } from '../notes/AppTile'
import { Named } from '../teams/parts'
import { when } from '../teams/when'
import { Holes } from './Holes'
import { Servers } from './Servers'
import { fixOf, stateOf } from './words'

const columns: Column<CheckedApp>[] = [
  {
    title: 'App',
    cell: ({ service_id, name, kind, project, environment }) => (
      <Named
        icon={<AppTile id={service_id} of={[kind]} size="small" />}
        about={`${project}, ${environment}`}
      >
        <Link
          to="/security-holes/$serviceId"
          params={{ serviceId: service_id }}
          className="hover:underline"
        >
          {name}
        </Link>
      </Named>
    ),
  },
  {
    title: 'Known holes',
    cell: (app) => {
      const { look, word } = stateOf(app)
      return (
        <Status look={look} still>
          {word}
        </Status>
      )
    },
  },
  {
    title: 'Fix ready',
    wideOnly: true,
    right: true,
    cell: (app) => <span className="text-muted">{fixOf(app)}</span>,
  },
  {
    title: 'Checked',
    wideOnly: true,
    right: true,
    cell: ({ at, problem }) => (
      <span className="text-muted">{problem ? '–' : <Time at={at} />}</span>
    ),
  },
]

export function Time({ at }: { at: number }) {
  const now = useNow()
  return (
    <time dateTime={new Date(at).toISOString()} title={new Date(at).toLocaleString()}>
      {when(at, now)}
    </time>
  )
}

/** Known holes in the apps that run, and the nightly check that finds them. */
export default function HoleWatch() {
  const { serviceId } = useParams({ strict: false }) as { serviceId?: string }
  const navigate = useNavigate()
  const [text, find] = useState('')
  const watch = api.useQuery(
    'get',
    '/hole-watch',
    {},
    {
      refetchInterval: ({ state }) =>
        state.data?.servers.some(({ working }) => working) ? 3_000 : 60_000,
    },
  )
  return (
    <Screen
      title="Security holes"
      about="Programs inside your apps in which somebody found a hole after you deployed them."
    >
      <Load query={watch}>
        {({ on, servers, apps }) => (
          <>
            {servers.length > 0 && <Servers servers={servers} />}
            {!on && servers.length === 0 && <Off />}
            {on && (
              <Section
                title="Apps and databases"
                actions={apps.length > 8 && <Tools label="Find an app" text={text} find={find} />}
              >
                <Table
                  label="Apps and databases"
                  rows={apps.filter(({ name, project }) =>
                    `${name} ${project}`.toLowerCase().includes(text.trim().toLowerCase()),
                  )}
                  id={(app) => app.service_id}
                  columns={columns}
                  empty={
                    text
                      ? 'No app has this name.'
                      : 'Nothing was checked yet. Apps show here after the first check.'
                  }
                />
              </Section>
            )}
          </>
        )}
      </Load>
      {serviceId && (
        <Holes
          key={serviceId}
          serviceId={serviceId}
          close={() => navigate({ to: '/security-holes' })}
        />
      )}
    </Screen>
  )
}

/** For people who cannot switch it on. */
function Off() {
  return (
    <Panel>
      <div className="flex max-w-prose gap-4">
        <ShieldAlert size={20} className="mt-0.5 shrink-0 text-muted" />
        <div>
          <p className="font-medium">The nightly check is off</p>
          <p className="text-muted">
            An owner of this Podnest can switch it on. Then your team hears about new holes in your
            apps.
          </p>
        </div>
      </div>
    </Panel>
  )
}
