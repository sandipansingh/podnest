import { Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { useFeatures } from '../../api/features'
import type { Connection } from '../../api/schema'
import { Button, Load, Screen } from '../../ui'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { Table, Tools } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { Window } from '../../ui/Window'
import { ChangeConnection, DeleteConnection } from './ChangeConnection'
import { type Team, useConnections, useTeams } from './data'
import { canTest, type Group, groupsOf, messagesOf, providerOf, statusOf } from './form'
import { NewConnection } from './NewConnection'
import { TestConnection } from './TestConnection'

export default function Connections() {
  const [adding, setAdding] = useState(false)
  const can = useCan()
  const { planned } = useFeatures()
  const connections = useConnections()
  const providers = api.useQuery('get', '/providers')
  const teams = useTeams()
  const mayAdd = teams.filter((team) => can('connections.create', { team_id: team.id }))
  const groups = providers.data && groupsOf(providers.data.items)
  // Saved ones stay, because a rented server is given back through its account.
  const offered = groups?.filter(({ kind }) => kind !== 'cloud' || !planned('rent_server'))
  return (
    <Screen
      title="Connections"
      about="Accounts of your team at Git hosts, DNS providers and others. Podnest uses them for your projects."
      actions={
        mayAdd.length > 0 &&
        offered && (
          <Button onClick={() => setAdding(true)}>
            <Plus size={16} />
            New connection
          </Button>
        )
      }
    >
      {adding && offered && (
        <Window title="New connection" close={() => setAdding(false)}>
          <NewConnection groups={offered} teams={mayAdd} close={() => setAdding(false)} />
        </Window>
      )}
      <Load query={providers}>
        {() => (
          <Load query={connections}>
            {(found) => (
              <Accounts
                connections={found}
                groups={groups ?? []}
                teams={teams}
                empty={
                  mayAdd.length > 0
                    ? 'There are no connections yet.'
                    : 'There are no connections yet. Only an Owner of the team can add one.'
                }
              />
            )}
          </Load>
        )}
      </Load>
    </Screen>
  )
}

type AccountsProps = { connections: Connection[]; groups: Group[]; teams: Team[]; empty: string }

function Accounts({ connections, groups, teams, empty }: AccountsProps) {
  const can = useCan()
  const now = useNow()
  const [text, find] = useState('')
  const [open, setOpen] = useState<{
    what: 'test' | 'change' | 'delete'
    connection: Connection
  }>()
  const close = () => setOpen(undefined)
  const nameOf = ({ kind, provider }: Connection) =>
    providerOf(groups, kind, provider)?.name ?? provider
  const wanted = text.trim().toLowerCase()
  const found = connections.filter((one) =>
    [one.name, nameOf(one)].some((name) => name.toLowerCase().includes(wanted)),
  )
  return (
    <div className="flex flex-col gap-3">
      {connections.length > 0 && (
        <Tools label="Find a connection" text={text} find={find}>
          <p className="ml-auto text-muted tabular-nums">
            {connections.length} {connections.length === 1 ? 'connection' : 'connections'}
          </p>
        </Tools>
      )}
      <Table
        label="Connections"
        rows={found}
        id={({ id }) => id}
        empty={connections.length > 0 ? 'No connection has this name.' : empty}
        columns={[
          {
            title: 'Name',
            cell: (one) => (
              <div className="flex items-center gap-3">
                <Tile of={[one.provider]} name={nameOf(one)} size="small" />
                <div className="min-w-0">
                  <p>{one.name}</p>
                  <p className="text-[13px] font-normal text-muted">{nameOf(one)}</p>
                </div>
              </div>
            ),
          },
          {
            title: 'Used for',
            wideOnly: true,
            cell: ({ kind }) => groups.find((group) => group.kind === kind)?.title ?? kind,
          },
          ...(teams.length > 1
            ? [
                {
                  title: 'Team',
                  wideOnly: true,
                  cell: ({ team_id }: Connection) =>
                    teams.find(({ id }) => id === team_id)?.name ?? '',
                },
              ]
            : []),
          {
            title: 'Status',
            cell: (one) => {
              const { text: word, look } = statusOf(one.status)
              const messages = messagesOf(one, now)
              return (
                <>
                  <Status look={look}>{word}</Status>
                  {messages && <p className="text-[13px] text-muted">{messages}</p>}
                </>
              )
            },
          },
        ]}
        actions={(connection) => (
          <>
            {canTest(connection.kind) && (
              <Button
                look="plain"
                aria-label={`Test ${connection.name}`}
                onClick={() => setOpen({ what: 'test', connection })}
              >
                Test
              </Button>
            )}
            {can('connections.update', { team_id: connection.team_id }) && (
              <Button
                look="plain"
                aria-label={`Change ${connection.name}`}
                onClick={() => setOpen({ what: 'change', connection })}
              >
                Change
              </Button>
            )}
            {can('connections.delete', { team_id: connection.team_id }) && (
              <Button
                look="danger-soft"
                aria-label={`Delete ${connection.name}`}
                onClick={() => setOpen({ what: 'delete', connection })}
              >
                Delete
              </Button>
            )}
          </>
        )}
      />
      {open?.what === 'test' && <TestConnection connection={open.connection} close={close} />}
      {open?.what === 'change' && (
        <Window title={`Change ${open.connection.name}`} close={close}>
          <ChangeConnection connection={open.connection} groups={groups} close={close} />
        </Window>
      )}
      {open?.what === 'delete' && <DeleteConnection connection={open.connection} close={close} />}
    </div>
  )
}
