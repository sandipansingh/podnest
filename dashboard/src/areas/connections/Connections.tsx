import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Connection } from '../../api/schema'
import { Button, Empty, Load, Screen } from '../../ui'
import { type Team, useConnections, useTeams } from './data'
import { ConnectionRow } from './ConnectionRow'
import { type Group, groupsOf } from './form'
import { NewConnection } from './NewConnection'

export default function Connections() {
  const [adding, setAdding] = useState(false)
  const can = useCan()
  const connections = useConnections()
  const providers = api.useQuery('get', '/providers')
  const teams = useTeams()
  const mayAdd = teams.filter((team) => can('connections.create', { team_id: team.id }))
  return (
    <Screen
      title="Connections"
      actions={
        mayAdd.length > 0 &&
        providers.data &&
        !adding && <Button onClick={() => setAdding(true)}>New connection</Button>
      }
    >
      <p className="text-muted">
        Accounts of your team at Git hosts, DNS providers and others. Podnest uses them for your
        projects.
      </p>
      <Load query={providers}>
        {({ items }) => {
          const groups = groupsOf(items)
          return (
            <>
              {adding && (
                <NewConnection groups={groups} teams={mayAdd} close={() => setAdding(false)} />
              )}
              <Load query={connections}>
                {(found) => (
                  <List
                    connections={found}
                    groups={groups}
                    teams={teams}
                    empty={
                      mayAdd.length > 0
                        ? 'There are no connections yet.'
                        : 'There are no connections yet. Only an Owner of the team can add one.'
                    }
                  />
                )}
              </Load>
            </>
          )
        }}
      </Load>
    </Screen>
  )
}

type ListProps = { connections: Connection[]; groups: Group[]; teams: Team[]; empty: string }

function List({ connections, groups, teams, empty }: ListProps) {
  if (connections.length === 0) return <Empty>{empty}</Empty>
  return (
    <ul className="divide-y divide-line rounded-md border border-line bg-panel">
      {connections.map((connection) => (
        <li key={connection.id} className="px-4 py-3">
          <ConnectionRow
            connection={connection}
            groups={groups}
            team={
              teams.length > 1
                ? teams.find((team) => team.id === connection.team_id)?.name
                : undefined
            }
          />
        </li>
      ))}
    </ul>
  )
}
