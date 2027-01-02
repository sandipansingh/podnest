import { Link } from '@tanstack/react-router'
import { api } from '../../api/client'
import type { AtRiskService } from '../../api/schema'
import { Empty, Load, Screen } from '../../ui'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { Table } from '../../ui/Table'
import { SourceTile, Tabs } from '../backups/parts'
import { Recovery } from '../backups/Recovery'
import { Named } from '../teams/parts'
import { summary, verdict } from './words'

/** What would be gone if a server broke now, the worst first. */
export default function AtRisk() {
  const found = api.useQuery('get', '/at-risk', {}, { refetchInterval: 60_000 })
  const now = useNow()
  return (
    <Screen
      title="What you would lose"
      about="If a server breaks now: what comes back from a copy in another place, and what is gone."
    >
      <Tabs />
      <Recovery />
      <Load query={found}>
        {({ services, without_data }) => (
          <>
            {services.length === 0 ? (
              <Empty>{summary(services, now)}</Empty>
            ) : (
              <>
                <p className="font-medium">{summary(services, now)}</p>
                <Table
                  label="What you would lose"
                  rows={services}
                  id={({ id }) => id}
                  empty=""
                  columns={[
                    {
                      title: 'Name',
                      cell: (one) => (
                        <Named
                          icon={<SourceTile source={tileOf(one)} podnest={false} />}
                          about={
                            <>
                              {one.project_name}, {one.environment_name}
                              {/* A phone has no space for a third column. */}
                              <span className="mt-1 block md:hidden">
                                <Lost of={one} now={now} />
                              </span>
                            </>
                          }
                        >
                          <Backups of={one} />
                        </Named>
                      ),
                    },
                    {
                      title: 'If its server is lost',
                      cell: (one) => {
                        const { word, look } = verdict(one, now)
                        return (
                          <Status look={look} still>
                            {word}
                          </Status>
                        )
                      },
                    },
                    {
                      title: 'You would lose',
                      wideOnly: true,
                      cell: (one) => <Lost of={one} now={now} />,
                    },
                  ]}
                />
              </>
            )}
            {services.some(({ safe }) => safe) && (
              <p className="max-w-prose text-muted">
                Podnest cannot always see where a place stands. Check that the named places are not
                on the same server as the app.
              </p>
            )}
            {without_data > 0 && (
              <p className="text-muted">
                {without_data === 1
                  ? '1 other app has no data of its own. It comes back from its code or image.'
                  : `${without_data} other apps have no data of their own. They come back from their code or image.`}
              </p>
            )}
          </>
        )}
      </Load>
    </Screen>
  )
}

function Lost({ of, now }: { of: AtRiskService; now: number }) {
  const { lost, todo } = verdict(of, now)
  return (
    <span className="block wrap-anywhere">
      <span className="block text-text">{lost}</span>
      {todo && <span className="block text-muted">{todo}</span>}
    </span>
  )
}

const tileOf = ({ id, name, kind, project_name }: AtRiskService) => ({
  id,
  name,
  kind,
  label: `${name} (${project_name})`,
  team_id: '',
})

/** Leads to where its backups are made. */
function Backups({ of: { id, name, kind, project_id } }: { of: AtRiskService }) {
  const look = 'hover:underline'
  const tab = 'backups'
  if (kind === 'database') {
    return (
      <Link className={look} to="/databases/$serviceId/$tab" params={{ serviceId: id, tab }}>
        {name}
      </Link>
    )
  }
  if (kind === 'app') {
    const params = { projectId: project_id, serviceId: id, tab }
    return (
      <Link className={look} to="/projects/$projectId/apps/$serviceId/$tab" params={params}>
        {name}
      </Link>
    )
  }
  const to =
    kind === 'compose' ? '/compose/$serviceId/$tab' : '/templates/installed/$serviceId/$tab'
  return (
    <Link className={look} to={to} params={{ serviceId: id, tab }}>
      {name}
    </Link>
  )
}
