import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button } from '../../ui'
import { Checklist } from '../../ui/Card'
import { stepsOf } from './first-steps'

const CLOSED = 'first-steps.closed'
const FEW = { params: { query: { limit: 100 } } }

type Props = { projects: Project[]; services: Service[] | undefined; teams: { id: string }[] }

/** For who sets this Podnest up. Whoever closes it does not see it again in this browser. */
export function FirstSteps(props: Props) {
  const can = useCan()
  const [closed, setClosed] = useState(() => localStorage.getItem(CLOSED) !== null)
  const mayAll = props.teams.some(({ id }) => can('connections.create', { team_id: id }))
  if (closed || !mayAll || !props.services) return null
  return (
    <Open
      {...props}
      services={props.services}
      close={() => {
        localStorage.setItem(CLOSED, 'yes')
        setClosed(true)
      }}
    />
  )
}

type OpenProps = { projects: Project[]; services: Service[]; close: () => void }

function Open({ projects, services, close }: OpenProps) {
  const apps = services.filter(({ kind }) => kind === 'app')
  const servers = api.useQuery('get', '/servers', FEW)
  const connections = api.useQuery('get', '/connections', FEW)
  const plans = api.useQuery('get', '/backup-plans', FEW)
  // There is no list of all domains. The oldest app is where a new install gets its first one.
  const first = apps.toSorted((a, b) => a.created_at - b.created_at)[0]
  const domains = api.useQuery(
    'get',
    '/services/{id}/domains',
    { params: { path: { id: first?.id ?? '' } } },
    { enabled: first !== undefined },
  )
  // It would jump if steps were ticked one after another.
  if (!servers.data || !connections.data || !plans.data || (first && !domains.data)) return null
  const steps = stepsOf({
    servers: servers.data.items.length,
    connections: connections.data.items,
    projects,
    apps: first ? [first] : [],
    domains: domains.data?.items.length ?? 0,
    plans: plans.data.items.length,
  })
  if (steps.every(({ done }) => done)) return null
  return (
    <Checklist
      title="First steps"
      steps={steps}
      close={
        <Button look="quiet" onClick={close}>
          Close
        </Button>
      }
    />
  )
}
