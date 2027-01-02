import { useQueries } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Load, Problem, Screen } from '../../ui'
import { Status } from '../../ui/Status'
import { type Column, Table, Tools } from '../../ui/Table'
import { AppTile } from '../notes/AppTile'
import { domainsOf, placeOf } from './data'
import { addressOf, certificateOf, detailsOf, type Domain, problemOf, stateOf } from './domain'
import { AddDomain } from './DomainForms'
import { DeployAddresses } from './DeployAddresses'
import { DomainWindow, type Opened } from './DomainWindow'
import { Address, Certificate, DomainTabs, RowButtons, State } from './parts'
import { LOCAL_SERVER, useTunnel } from './tunnel'

/** One address: a domain, or without one the address that Podnest gave the app. */
type Entry = { app: Service; domain?: Domain }

/** Every address of every app. */
export default function Domains() {
  const [after, setAfter] = useState<string>()
  const services = api.useQuery('get', '/services', { params: { query: { limit: 50, after } } })
  const apps = services.data?.items.filter(({ kind }) => kind !== 'database') ?? []
  const domains = useQueries({ queries: apps.map(({ id }) => domainsOf(id)) })
  const projects = api.useQuery('get', '/projects', { params: { query: { limit: 100 } } })
  const projectOf = (app: Service) => projects.data?.items.find(({ id }) => id === app.project_id)
  const tunnel = useTunnel(LOCAL_SERVER)
  const can = useCan()
  const may = (verb: string, app: Service) => {
    const project = projectOf(app)
    return project !== undefined && can(`domains.${verb}`, placeOf(app, project.team_id))
  }

  const [text, find] = useState('')
  const [adding, setAdding] = useState(false)
  const [opened, setOpened] = useState<Opened>()

  const all = apps.flatMap((app, at): Entry[] => [
    ...(domains[at]?.data?.items ?? []).map((domain) => ({ app, domain })),
    ...(app.url ? [{ app }] : []),
  ])
  const wanted = text.trim().toLowerCase()
  const shown = all
    .filter(({ app, domain }) =>
      [domain?.host ?? app.url, app.name, projectOf(app)?.name, domain?.redirect_to].some((part) =>
        part?.toLowerCase().includes(wanted),
      ),
    )
    .toSorted((a, b) => rank(a) - rank(b))
  const chosen = all.find(({ domain }) => domain && domain.id === opened?.domain)
  const choices = apps.filter((app) => may('create', app))
  const next = services.data?.next

  return (
    <Screen
      title="Domains"
      about="Every address of your apps, and what is left to do for it."
      actions={
        choices.length > 0 && (
          <Button onClick={() => setAdding(true)}>
            <Plus size={16} />
            Add domain
          </Button>
        )
      }
    >
      <DomainTabs />
      <Load query={services}>
        {() => (
          <div className="flex flex-col gap-4">
            {all.length > 0 && <Tools label="Find a domain or app" text={text} find={find} />}
            <Problem error={domains.find(({ error }) => error)?.error} />
            <Table
              label="Domains"
              rows={shown}
              id={({ app, domain }) => domain?.id ?? app.id}
              empty={emptyText({
                hidden: all.length > 0,
                loading: domains.some((one) => one.isPending),
                apps: apps.length > 0,
              })}
              {...partsOf({
                tunnel: Boolean(tunnel),
                projectOf: (app) => projectOf(app)?.name,
                may,
                open: (what, { id }) => setOpened({ what, domain: id }),
              })}
            />
            {(next || after) && (
              <div className="flex justify-end gap-2">
                {after && (
                  <Button look="plain" onClick={() => setAfter(undefined)}>
                    First page
                  </Button>
                )}
                {next && (
                  <Button look="plain" onClick={() => setAfter(next)}>
                    Next page
                  </Button>
                )}
              </div>
            )}
          </div>
        )}
      </Load>
      <DeployAddresses />
      {adding && (
        <AddDomain
          apps={choices}
          taken={(id) =>
            all.flatMap(({ app, domain }) => (domain && app.id === id ? [domain] : []))
          }
          added={(domain) => setOpened({ what: 'set-up', domain })}
          close={() => setAdding(false)}
        />
      )}
      {opened && chosen?.domain && (
        <DomainWindow
          app={chosen.app}
          domain={chosen.domain}
          what={opened.what}
          mayChange={may('update', chosen.app)}
          close={() => setOpened(undefined)}
        />
      )}
    </Screen>
  )
}

/** What needs a person comes first, and Podnest's own addresses last. */
function rank({ domain }: Entry): number {
  if (!domain) return 3
  const { step } = stateOf(domain.status)
  if (domain.problem || step === 'failed') return 0
  return step === 'done' ? 2 : 1
}

function emptyText(is: { hidden: boolean; loading: boolean; apps: boolean }): string {
  if (is.hidden) return 'Nothing has this name.'
  if (is.loading) return 'Loading…'
  return is.apps
    ? 'No app has an address yet.'
    : 'You have no apps yet. Create one in a project first.'
}

type PartsProps = {
  tunnel: boolean
  projectOf: (app: Service) => string | undefined
  may: (verb: string, app: Service) => boolean
  open: (what: Opened['what'], domain: Domain) => void
}

function partsOf({ tunnel, projectOf, may, open }: PartsProps) {
  const state = ({ app, domain }: Entry) =>
    domain ? <State domain={domain} open={() => open('set-up', domain)} /> : <AppState app={app} />
  const columns: Column<Entry>[] = [
    {
      title: 'Domain',
      cell: (entry) => {
        const { app, domain } = entry
        const url = app.url ?? ''
        return (
          <Address
            href={domain ? addressOf(domain) : url}
            name={domain?.host ?? url.replace(/^https?:\/\//, '')}
            problem={domain && problemOf(domain)}
          >
            {state(entry)}
          </Address>
        )
      },
    },
    {
      title: 'Goes to',
      wideOnly: true,
      cell: ({ app, domain }) => <GoesTo app={app} domain={domain} project={projectOf(app)} />,
    },
    {
      title: 'Certificate',
      wideOnly: true,
      cell: ({ app, domain }) => (
        <Certificate>
          {domain
            ? certificateOf(domain, app.server_id === LOCAL_SERVER && tunnel)
            : 'From Podnest'}
        </Certificate>
      ),
    },
    { title: 'Status', cell: state, wideOnly: true },
  ]
  const actions = ({ app, domain }: Entry) =>
    domain && (
      <RowButtons
        host={domain.host}
        off={domain.is_off}
        change={may('update', app) ? () => open('change', domain) : undefined}
        power={may('update', app) ? () => open('switch', domain) : undefined}
        remove={may('delete', app) ? () => open('remove', domain) : undefined}
      />
    )
  return { columns, actions }
}

type GoesToProps = { app: Service; domain?: Domain; project?: string }

function GoesTo({ app, domain, project }: GoesToProps) {
  const details = [project, ...(domain ? detailsOf(domain) : [])].filter(Boolean)
  return (
    <div className="flex items-center gap-3">
      <AppTile id={app.id} of={[app.source?.kind, app.kind]} size="small" />
      <div className="min-w-0">
        <Link
          // It leads on to the page of the kind.
          to="/projects/$projectId/apps/$serviceId/$tab"
          params={{ projectId: app.project_id, serviceId: app.id, tab: 'domains' }}
          className="font-medium hover:underline"
        >
          {app.name}
        </Link>
        <p className="text-muted">{details.join(' · ')}</p>
      </div>
    </div>
  )
}

function AppState({ app }: { app: Service }) {
  if (app.stopped) return <Status look="asleep">Stopped</Status>
  if (!app.live_deploy_id) return <Status look="asleep">Not deployed</Status>
  return <Status look="live">Live</Status>
}
