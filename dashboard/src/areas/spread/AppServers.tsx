import { Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { PLANNED, useFeatures } from '../../api/features'
import type { Project, Server, Service, ServiceServer } from '../../api/schema'
import { Button, Load } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { useRefresh } from '../projects/data'
import { useServers } from '../servers/data'
import { canAdd, copies, stateOn } from './servers'

type Props = { app: Service; project: Project }

/** The servers that run this app and share its visitors. */
export default function AppServers({ app, project }: Props) {
  const params = { path: { id: app.id } }
  const on = api.useQuery(
    'get',
    '/services/{id}/servers',
    { params },
    {
      refetchInterval: ({ state }) =>
        state.data?.items.some((at) => at.state === 'starting') ? 2_000 : 10_000,
    },
  )
  return <Load query={on}>{({ items }) => <Servers app={app} project={project} on={items} />}</Load>
}

function Servers({ app, project, on }: Props & { on: ServiceServer[] }) {
  const [adding, setAdding] = useState(false)
  const [removing, setRemoving] = useState<ServiceServer>()
  const can = useCan()
  const { has, planned } = useFeatures()
  // Not everybody who sees the app may see servers. Then the main one has no state here.
  const servers = useServers().data ?? []
  const main = on.find(({ own }) => own)
  const mayChange = can('services.update', {
    team_id: project.team_id,
    project_id: project.id,
    environment_id: app.environment_id,
  })
  return (
    <Section
      title="Servers"
      about={
        main &&
        `All visitors arrive at ${main.name}. If ${main.name} goes away, the app is offline.`
      }
      actions={
        mayChange &&
        has('several_servers') && (
          <Button look="plain" onClick={() => setAdding(true)}>
            <Plus size={16} />
            Add server
          </Button>
        )
      }
    >
      <List label="Servers of this app">
        {on.map((at) => (
          <Place
            key={at.server_id}
            at={at}
            servers={servers}
            remove={mayChange && !at.own ? () => setRemoving(at) : undefined}
          />
        ))}
      </List>
      {planned('several_servers') && (
        <p className="text-muted">Running one app on several servers {PLANNED}</p>
      )}
      {on.length === 1 && has('several_servers') && (
        <p className="text-muted">
          Add servers to share the visitors between them. If one of the added servers goes away, the
          others go on without it.
        </p>
      )}
      {adding && (
        <Add app={app} on={on} free={canAdd(servers, on)} close={() => setAdding(false)} />
      )}
      {removing && <Remove app={app} on={on} at={removing} close={() => setRemoving(undefined)} />}
    </Section>
  )
}

type PlaceProps = { at: ServiceServer; servers: Server[]; remove?: () => void }

function Place({ at, servers, remove }: PlaceProps) {
  const state = stateOn(at, servers)
  const does = at.own
    ? 'Main server. Builds the app, gets all visitors and runs a copy.'
    : 'Runs a copy.'
  return (
    <Row
      title={
        <span className="flex items-center gap-3">
          <Tile size="small" name={at.name} />
          {at.name}
        </span>
      }
      about={<p className="mt-1">{at.problem ?? does}</p>}
    >
      {state && <Status look={state.look}>{state.word}</Status>}
      {remove && (
        <Button look="danger-soft" aria-label={`Remove ${at.name}`} onClick={remove}>
          Remove
        </Button>
      )}
    </Row>
  )
}

type ChangeProps = { app: Service; on: ServiceServer[]; close: () => void }

function useChange({ close }: ChangeProps, done: string) {
  const refresh = useRefresh()
  return api.useMutation('put', '/services/{id}/servers', {
    onSuccess: async (answer) => {
      close()
      offerUndo(done, answer)
      await refresh()
    },
  })
}

function Add({ free, ...props }: ChangeProps & { free: Server[] }) {
  const [chosen, choose] = useState(free[0]?.id ?? '')
  const name = free.find(({ id }) => id === chosen)?.name
  const params = { path: { id: props.app.id } }
  const body = { server_ids: [...copies(props.on), chosen] }
  // The server says what this app loses on several servers, or why it cannot run there.
  const plan = api.useQuery(
    'put',
    '/services/{id}/servers',
    { params: { ...params, query: { plan: true } }, body },
    { enabled: chosen !== '', retry: false, staleTime: 0, gcTime: 0 },
  )
  const change = useChange(props, `${name} was added.`)
  const warnings = plan.data && 'change' in plan.data ? plan.data.change.warnings : []
  return (
    <Confirm
      title={`Run ${props.app.name} on another server?`}
      action="Add server"
      pending={plan.data === undefined || change.isPending}
      error={change.error ?? plan.error}
      onConfirm={() => change.mutate({ params, body })}
      close={props.close}
    >
      {free.length === 0 ? (
        <p>
          There is no other server that works right now. Podnest&apos;s own server can only be the
          main server of an app.
        </p>
      ) : (
        <Select label="Server" value={chosen} onChange={(event) => choose(event.target.value)}>
          {free.map((server) => (
            <option key={server.id} value={server.id}>
              {server.name}
            </option>
          ))}
        </Select>
      )}
      {plan.isFetching && <p className="text-muted">Loading…</p>}
      {warnings.length > 0 && (
        <ul className="flex list-disc flex-col gap-2 pl-5 text-muted">
          {warnings.map((warning) => (
            <li key={warning} className="wrap-anywhere">
              {warning}
            </li>
          ))}
        </ul>
      )}
    </Confirm>
  )
}

function Remove({ at, ...props }: ChangeProps & { at: ServiceServer }) {
  const change = useChange(props, `${at.name} was removed.`)
  const server_ids = copies(props.on).filter((id) => id !== at.server_id)
  return (
    <Confirm
      look="danger"
      title={`Remove ${props.app.name} from ${at.name}?`}
      action="Remove server"
      pending={change.isPending}
      error={change.error}
      onConfirm={() =>
        change.mutate({ params: { path: { id: props.app.id } }, body: { server_ids } })
      }
      close={props.close}
    >
      <p>
        New visitors go to the other servers. After about half a minute, the copy on {at.name} stops
        and is deleted there.
      </p>
    </Confirm>
  )
}
