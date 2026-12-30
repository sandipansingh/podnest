import { useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { components } from '../../api/schema'
import { Button, Empty, Load, Planned, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { type Domain, stateOf } from './domain'
import { AddDomain, ChangeDomain } from './DomainForms'
import { DomainHelp } from './DomainHelp'
import { otherWww } from './host'
import { useTunnel } from './tunnel'

type Service = components['schemas']['Service']

/** The domains of one app, inside the app's page. */
export default function AppDomains({ app }: { app: Service }) {
  const [adding, setAdding] = useState(false)
  const domains = api.useQuery(
    'get',
    '/services/{id}/domains',
    { params: { path: { id: app.id }, query: { limit: 100 } } },
    {
      // Until each one is live, look again so that the state changes without a reload.
      refetchInterval: ({ state }) =>
        state.data?.items.some(({ status }) => stateOf(status).step !== 'done') ? 10_000 : false,
    },
  )
  const project = api.useQuery('get', '/projects/{id}', {
    params: { path: { id: app.project_id } },
  })
  const can = useCan()
  const may = (verb: 'create' | 'update' | 'delete') =>
    project.data !== undefined &&
    can(`domains.${verb}`, {
      team_id: project.data.team_id,
      project_id: app.project_id,
      environment_id: app.environment_id,
    })

  return (
    <div className="flex flex-col gap-8">
      <section className="flex flex-col gap-3">
        <h2 className="font-medium">Address from Podnest</h2>
        {app.url ? (
          <a href={app.url} target="_blank" rel="noreferrer" className="self-start underline">
            {app.url}
          </a>
        ) : (
          <p className="text-muted">
            This install has no domain for apps, so this app has no address of its own.
          </p>
        )}
      </section>

      <section className="flex flex-col gap-3">
        <div className="flex min-h-9 items-center justify-between gap-4">
          <h2 className="font-medium">Your domains</h2>
          {domains.data && may('create') && !adding && (
            <Button onClick={() => setAdding(true)}>Add domain</Button>
          )}
        </div>
        {adding && domains.data && (
          <AddDomain serviceId={app.id} taken={domains.data.items} close={() => setAdding(false)} />
        )}
        <Load query={domains}>
          {({ items }) =>
            items.length === 0 ? (
              !adding && <Empty>This app has no domain of its own yet.</Empty>
            ) : (
              <ul className="divide-y divide-line rounded-md border border-line bg-panel">
                {items.map((domain) => (
                  <Row
                    key={domain.id}
                    app={app}
                    domain={domain}
                    all={items}
                    mayAdd={may('create')}
                    mayChange={may('update')}
                    mayRemove={may('delete')}
                  />
                ))}
              </ul>
            )
          }
        </Load>
      </section>

      <section className="flex flex-col gap-3">
        <h2 className="font-medium">Login gate</h2>
        <p className="text-muted">
          Only people who can see this app in Podnest will be able to open it. Until this is built,
          everyone with the address can.
        </p>
        <Planned />
      </section>
    </div>
  )
}

type RowProps = {
  app: Service
  domain: Domain
  all: Domain[]
  mayAdd: boolean
  mayChange: boolean
  mayRemove: boolean
}

function Row({ app, domain, all, mayAdd, mayChange, mayRemove }: RowProps) {
  const queries = useQueryClient()
  const [open, setOpen] = useState<'change' | 'remove'>()
  const tunnel = useTunnel(app.server_id)
  const reload = () => queries.invalidateQueries({ queryKey: ['get', '/services/{id}/domains'] })
  const remove = api.useMutation('delete', '/services/{id}/domains/{item}', {
    onSuccess: async (answer) => {
      setOpen(undefined)
      offerUndo(`${domain.host} was removed.`, answer)
      await reload()
    },
  })
  const add = api.useMutation('post', '/services/{id}/domains', { onSuccess: reload })
  const state = stateOf(domain.status)
  const twin = domain.redirect_to ? undefined : otherWww(domain.host)
  const offerTwin = mayAdd && twin && !all.some(({ host }) => host === twin)
  const goesTo = [
    domain.redirect_to && `Leads visitors to ${domain.redirect_to}`,
    domain.path !== '/' && `Only ${domain.path}`,
    domain.port && `Port ${domain.port}`,
    domain.certificate_id && 'Own certificate',
  ].filter(Boolean)

  return (
    <li className="flex flex-col gap-4 px-4 py-3">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <a
          href={`https://${domain.host}${domain.path}`}
          target="_blank"
          rel="noreferrer"
          className="font-medium break-all underline"
        >
          {domain.host}
        </a>
        <span className={`rounded-sm px-2 py-0.5 ${state.look}`}>{state.word}</span>
        <span className="text-muted">{goesTo.join(' · ')}</span>
        <span className="ml-auto flex gap-2">
          {mayChange && (
            <Button
              look="plain"
              aria-label={`Change ${domain.host}`}
              aria-expanded={open === 'change'}
              onClick={() => setOpen(open === 'change' ? undefined : 'change')}
            >
              Change
            </Button>
          )}
          {mayRemove && (
            <Button
              look="plain"
              aria-label={`Remove ${domain.host}`}
              onClick={() => setOpen('remove')}
            >
              Remove
            </Button>
          )}
        </span>
      </div>
      {open === 'change' && (
        <ChangeDomain serviceId={app.id} domain={domain} close={() => setOpen(undefined)} />
      )}
      {open === 'remove' && (
        <Confirm
          title={`Remove ${domain.host}?`}
          action="Remove domain"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: app.id, item: domain.id } } })}
          close={() => setOpen(undefined)}
        >
          <p>
            Visitors of {domain.host} no longer reach this app. The DNS record stays at your
            provider until you delete it there.
          </p>
        </Confirm>
      )}
      {state.step !== 'done' && <DomainHelp domain={domain} step={state.step} tunnel={tunnel} />}
      {offerTwin && (
        <div className="flex flex-wrap items-center gap-3">
          <p className="text-muted">{twin} does not lead here yet.</p>
          <Button
            look="plain"
            disabled={add.isPending}
            onClick={() =>
              add.mutate({
                params: { path: { id: app.id } },
                body: { host: twin, redirect_to: domain.host },
              })
            }
          >
            Lead {twin} to {domain.host}
          </Button>
          <Problem error={add.error} />
        </div>
      )}
    </li>
  )
}
