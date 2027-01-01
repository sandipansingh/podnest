import { useQuery, useQueryClient } from '@tanstack/react-query'
import { ExternalLink, Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, buttonLook, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { type Column, List, Row, Table } from '../../ui/Table'
import { DOMAINS, domainsOf, placeOf } from './data'
import { addressOf, certificateOf, detailsOf, type Domain, problemOf } from './domain'
import { AddDomain } from './DomainForms'
import { DomainWindow, type Opened } from './DomainWindow'
import { otherWww } from './host'
import { LoginGate } from './LoginGate'
import { MainAddress } from './MainAddress'
import { Address, Certificate, RowButtons, State } from './parts'
import { LOCAL_SERVER, useTunnel } from './tunnel'
import { nounOf } from '../projects/noun'
import { NoAddress, reachOf } from '../projects/Reach'

/** The domains of one app, inside the app's page. */
export default function AppDomains({ app, project }: { app: Service; project: Project }) {
  const [adding, setAdding] = useState(false)
  const [opened, setOpened] = useState<Opened>()
  const domains = useQuery(domainsOf(app.id))
  const tunnel = useTunnel(app.server_id)
  const can = useCan()
  const place = placeOf(app, project.team_id)
  const open = reachOf(app) === 'public'
  const mayAdd = can('domains.create', place) && open
  const mayChange = can('domains.update', place)
  const mayRemove = can('domains.delete', place)
  const chosen = domains.data?.items.find(({ id }) => id === opened?.domain)

  return (
    <>
      <Section
        title="Your domains"
        about={
          open
            ? `Visitors reach ${app.name} at these addresses.`
            : `Visitors cannot open ${app.name}, so its domains do not answer. Its settings say who can open it.`
        }
        actions={
          domains.data &&
          mayAdd && (
            <Button look="plain" onClick={() => setAdding(true)}>
              <Plus size={16} />
              Add domain
            </Button>
          )
        }
      >
        <Load query={domains}>
          {({ items }) => (
            <>
              <Table
                label="Your domains"
                rows={items}
                id={({ id }) => id}
                empty={`This ${nounOf(app)} has no domain of its own yet.`}
                {...partsOf({
                  noun: nounOf(app),
                  tunnel: Boolean(tunnel),
                  mayChange,
                  mayRemove,
                  setOpened,
                })}
              />
              {mayAdd && <Twins app={app} all={items} />}
              {app.kind === 'template' &&
                can('services.update', place) &&
                can('env_vars.update', place) && <MainAddress app={app} domains={items} />}
            </>
          )}
        </Load>
      </Section>

      <Section title="Address from Podnest">
        <List>
          {open ? (
            <Row
              title={app.url ?? `This ${nounOf(app)} has no address of its own`}
              about={
                app.url
                  ? `It always leads to this ${nounOf(app)}, also without a domain of your own.`
                  : app.server_id === LOCAL_SERVER
                    ? 'This install has no domain for apps.'
                    : 'It runs on another server. Add a domain of your own that leads to that server.'
              }
            >
              {app.url && (
                <a href={app.url} target="_blank" rel="noreferrer" className={buttonLook('plain')}>
                  <ExternalLink size={16} />
                  Open
                </a>
              )}
            </Row>
          ) : (
            <Row title={<NoAddress app={app} />} />
          )}
          {open && app.base_url && (
            <Row title={app.base_url} about="It is below the base domain of the project.">
              <a
                href={app.base_url}
                target="_blank"
                rel="noreferrer"
                className={buttonLook('plain')}
              >
                <ExternalLink size={16} />
                Open
              </a>
            </Row>
          )}
        </List>
      </Section>

      {open && <LoginGate app={app} mayChange={can('services.update', place)} />}

      {adding && domains.data && (
        <AddDomain
          apps={[app]}
          taken={() => domains.data.items}
          added={(domain) => setOpened({ what: 'set-up', domain })}
          close={() => setAdding(false)}
        />
      )}
      {opened && chosen && (
        <DomainWindow
          app={app}
          domain={chosen}
          what={opened.what}
          mayChange={mayChange}
          close={() => setOpened(undefined)}
        />
      )}
    </>
  )
}

type PartsProps = {
  noun: string
  tunnel: boolean
  mayChange: boolean
  mayRemove: boolean
  setOpened: (opened: Opened) => void
}

function partsOf({ noun, tunnel, mayChange, mayRemove, setOpened }: PartsProps) {
  const state = (domain: Domain) => (
    <State domain={domain} open={() => setOpened({ what: 'set-up', domain: domain.id })} />
  )
  const columns: Column<Domain>[] = [
    {
      title: 'Domain',
      cell: (domain) => (
        <Address href={addressOf(domain)} name={domain.host} problem={problemOf(domain)}>
          {state(domain)}
        </Address>
      ),
    },
    {
      title: 'Goes to',
      cell: (domain) => detailsOf(domain).join(' · ') || `This ${noun}`,
      wideOnly: true,
    },
    {
      title: 'Certificate',
      cell: (domain) => <Certificate>{certificateOf(domain, tunnel)}</Certificate>,
      wideOnly: true,
    },
    { title: 'Status', cell: state, wideOnly: true },
  ]
  if (!mayChange && !mayRemove) return { columns }
  const actions = ({ id, host, is_off }: Domain) => (
    <RowButtons
      host={host}
      off={is_off}
      change={mayChange ? () => setOpened({ what: 'change', domain: id }) : undefined}
      power={mayChange ? () => setOpened({ what: 'switch', domain: id }) : undefined}
      remove={mayRemove ? () => setOpened({ what: 'remove', domain: id }) : undefined}
    />
  )
  return { columns, actions }
}

/** Offers `www.shop.com` for `shop.com`, and the other way round. */
function Twins({ app, all }: { app: Service; all: Domain[] }) {
  const queries = useQueryClient()
  const add = api.useMutation('post', '/services/{id}/domains', {
    onSuccess: () => queries.invalidateQueries(DOMAINS),
  })
  const missing = all.flatMap(({ host, redirect_to }) => {
    const twin = redirect_to ? undefined : otherWww(host)
    return twin && !all.some((other) => other.host === twin) ? [{ host, twin }] : []
  })
  if (missing.length === 0) return null
  return (
    <>
      <List label="Missing names">
        {missing.map(({ host, twin }) => (
          <Row key={twin} title={`${twin} does not lead here yet`} about="Some visitors type it.">
            <Button
              look="plain"
              disabled={add.isPending}
              onClick={() =>
                add.mutate({
                  params: { path: { id: app.id } },
                  body: { host: twin, redirect_to: host },
                })
              }
            >
              Lead {twin} to {host}
            </Button>
          </Row>
        ))}
      </List>
      <Problem error={add.error} />
    </>
  )
}
