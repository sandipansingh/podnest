import { ExternalLink } from 'lucide-react'
import { type FormEvent, useEffect, useRef, useState } from 'react'
import { useCan } from '../../api/access'
import { ApiError, api, codeOf } from '../../api/client'
import type { OwnName, PodnestDomains } from '../../api/schema'
import { Button, buttonLook, Field, Load, Problem, Submit } from '../../ui'
import { Facts, Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Copy } from '../../ui/Copy'
import { useNow } from '../../ui/now'
import { StateLine } from '../../ui/State'
import { Status } from '../../ui/Status'
import { List, Row, Table } from '../../ui/Table'
import { Steps } from '../../ui/Window'
import { ago } from '../deploys/words'
import { recordNames } from '../domains/host'
import { appsFor, readOwn, startWith } from './own-domains'
import { isForbidden, OnlyFirstTeam, Page } from './Page'
import { type Asked, progressOf } from './update'

type Names = { dashboard_domain: string; apps_domain: string }

const LATE = 3 * 60_000
const SILENT = 15_000

/** The dashboard's own domain and the one of the apps: which they are, and moving to others. */
export default function OwnDomains() {
  const [asked, setAsked] = useState<Asked & { to: string }>()
  useEffect(() => {
    if (!asked || asked.late) return
    const timer = setTimeout(() => setAsked({ ...asked, late: true }), LATE)
    return () => clearTimeout(timer)
  }, [asked])
  const query = api.useQuery(
    'get',
    '/system/domains',
    {},
    {
      // This address stops in the middle of it, or is away for a moment. So it keeps asking.
      refetchInterval: ({ state }) =>
        progressOf(state.data?.change, asked) === 'going' ? 3_000 : false,
    },
  )
  const progress = progressOf(query.data?.change, asked)
  const to = asked?.to ?? query.data?.change?.tried ?? ''
  const silent = useSilence(progress === 'going', query.dataUpdatedAt)
  const moved = silent && to !== '' && to !== window.location.hostname
  if (isForbidden(query.error) || codeOf(query.error) === 'not_found') {
    return (
      <Page>
        <OnlyFirstTeam />
      </Page>
    )
  }
  return (
    <Page>
      {query.data ? (
        <Parts
          now={query.data}
          progress={progress}
          to={to}
          moved={moved}
          started={(names) =>
            setAsked({ last: query.data?.change?.at ?? 0, to: names.dashboard_domain })
          }
        />
      ) : (
        <Load query={query}>{() => null}</Load>
      )}
    </Page>
  )
}

/**
 * Whether this address has been silent for longer than a restart takes, so that Podnest is most
 * likely at the new one. The page may not ask another address itself, see the rules `web` sends.
 */
function useSilence(look: boolean, lastAnswer: number) {
  // The answer after which nothing came for too long.
  const [last, setLast] = useState<number>()
  useEffect(() => {
    if (!look) return
    const timer = setTimeout(() => setLast(lastAnswer), SILENT)
    return () => clearTimeout(timer)
  }, [look, lastAnswer])
  return look && last === lastAnswer
}

type PartsProps = {
  now: PodnestDomains
  progress: ReturnType<typeof progressOf>
  to: string
  moved: boolean
  started: (names: Names) => void
}

const WORDS = {
  going: ['building', 'Moving'],
  done: ['live', 'Moved'],
  failed: ['failed', 'Not changed'],
  late: ['failed', 'Not started'],
} as const

function Parts({ now, progress, to, moved, started }: PartsProps) {
  const time = useNow()
  const { change } = now
  const mayChange = useCan()('*')
  const top = useRef<HTMLOutputElement>(null)
  const going = progress === 'going'
  // The button that starts it is far below.
  useEffect(() => {
    if (going) top.current?.scrollIntoView({ block: 'nearest' })
  }, [going])
  return (
    <>
      <output ref={top} className="scroll-mt-20 empty:hidden">
        {progress === 'going' && (
          <span className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-line bg-panel px-5 py-4 shadow-card">
            {moved ? (
              <>
                <span className="flex flex-col gap-1">
                  <StateLine look="live" word="This address has stopped." />
                  <span className="text-muted">
                    Podnest should be at the new one now. Sign in there with your password. If it
                    does not open, keep this page: Podnest comes back here within a few minutes.
                  </span>
                </span>
                <a href={`https://${to}`} className={buttonLook()}>
                  <ExternalLink size={16} />
                  Open {to}
                </a>
              </>
            ) : (
              <span className="flex flex-col gap-1">
                <StateLine look="building" word="Moving." />
                <span className="text-muted">
                  {(change?.state === 'running' && change.message) ||
                    'Podnest checks the domains and gets their certificates.'}{' '}
                  Keep this page open, it shows what to do next.
                </span>
              </span>
            )}
          </span>
        )}
      </output>
      {progress === 'failed' && change && (
        <Problem
          error={new Error(`The domains were not changed. ${change.message ?? ''}`.trim())}
        />
      )}
      {progress === 'late' && (
        <Problem
          error={
            new Error(
              'The server did not start the change. Run "podnest-admin change-domain" on the server.',
            )
          }
        />
      )}
      <Facts
        facts={[
          { title: 'Dashboard', value: <Address text={now.dashboard_domain} /> },
          { title: 'Apps', value: <Address text={now.apps_domain && `*.${now.apps_domain}`} /> },
          {
            title: 'Last change',
            value:
              progress === 'none' ? (
                'None yet'
              ) : (
                <StateLine look={WORDS[progress][0]} word={WORDS[progress][1]}>
                  {change?.at && (progress === 'done' || progress === 'failed') && (
                    <span title={new Date(change.at).toLocaleString()}>{ago(change.at, time)}</span>
                  )}
                </StateLine>
              ),
          },
        ]}
      />
      {mayChange && now.dashboard_domain && now.apps_domain && (
        <Move
          // The form starts again with what is in use after a change.
          key={`${now.dashboard_domain} ${now.apps_domain}`}
          now={now}
          busy={progress === 'going'}
          started={started}
        />
      )}
      <Section title="What a move changes">
        <List label="What a move changes">
          <Row
            title="The old addresses stop"
            about="They do not lead to the new ones. Links that you shared and open invitations need the new address."
          />
          <Row
            title="Everybody signs in again"
            about="Use your password. Passkeys belong to the old address, so add new ones afterwards."
          />
          <Row
            title="Other services need the new address"
            about="Change it at GitHub and at every sign-in provider and company login that you connected."
          />
          <Row
            title="Domains of your own apps stay"
            about="Only the free addresses that Podnest gives to apps move."
          />
          <Row
            title="If something goes wrong"
            about={
              <>
                Podnest keeps the old addresses if the new ones do not work. To go back later, run{' '}
                <span className="font-mono text-text">podnest-admin change-domain --back</span> on
                the server.
              </>
            }
          />
        </List>
      </Section>
    </>
  )
}

const wrong = (field: string, message: string) => new ApiError('invalid', message, field)

function Move(props: { now: PodnestDomains; busy: boolean; started: (names: Names) => void }) {
  const { now, busy, started } = props
  const [dashboard, setDashboard] = useState(startWith(now.dashboard_domain))
  // Follows the first field until somebody types in it.
  const [typed, setTyped] = useState<string | undefined>(startWith(now.apps_domain) || undefined)
  const apps = typed ?? appsFor(dashboard)
  const [names, setNames] = useState<Names>()
  const [mistake, setMistake] = useState<ApiError>()
  const [open, setOpen] = useState(false)
  const check = api.useQuery(
    'get',
    '/system/domains/check',
    { params: { query: names ?? { dashboard_domain: '', apps_domain: '' } } },
    {
      enabled: names !== undefined && !busy,
      retry: false,
      staleTime: 0,
      gcTime: 0,
      refetchInterval: ({ state }) =>
        state.status === 'success' && !state.data?.every(({ ok }) => ok) ? 10_000 : false,
    },
  )
  const error = mistake ?? check.error
  const found = names && check.data
  const ready = found?.every(({ ok }) => ok) ?? false

  const send = (event: FormEvent) => {
    event.preventDefault()
    const [one, two] = [readOwn(dashboard), readOwn(apps)]
    setNames(undefined)
    if (one.problem !== undefined) return setMistake(wrong('dashboard_domain', one.problem))
    if (two.problem !== undefined) return setMistake(wrong('apps_domain', two.problem))
    if (one.host === now.dashboard_domain && two.host === now.apps_domain) {
      return setMistake(wrong('dashboard_domain', 'Podnest already uses these domains.'))
    }
    setMistake(undefined)
    setNames({ dashboard_domain: one.host, apps_domain: two.host })
    if (names?.dashboard_domain === one.host && names.apps_domain === two.host) check.refetch()
  }
  const typing = {
    required: true,
    disabled: busy,
    autoCapitalize: 'none',
    autoCorrect: 'off',
    spellCheck: false,
    error,
  }
  return (
    <Section title="Use your own domain">
      <div className="rounded-lg border border-line bg-panel p-5">
        <Steps
          steps={[
            {
              title: 'Choose the domains',
              children: (
                <form onSubmit={send} className="flex flex-col gap-4">
                  <div className="grid gap-4 md:grid-cols-2">
                    <Field
                      {...typing}
                      label="Dashboard"
                      name="dashboard_domain"
                      placeholder="deploy.example.com"
                      hint="Where you open Podnest."
                      value={dashboard}
                      onChange={(event) => {
                        setDashboard(event.target.value)
                        setNames(undefined)
                      }}
                    />
                    <Field
                      {...typing}
                      label="Apps"
                      name="apps_domain"
                      placeholder="apps.example.com"
                      hint="Every app gets a free address below it."
                      value={apps}
                      onChange={(event) => {
                        setTyped(event.target.value)
                        setNames(undefined)
                      }}
                    />
                  </div>
                  <Problem error={error} fields={['dashboard_domain', 'apps_domain']} />
                  {!busy && (
                    <div className="flex">
                      <Submit pending={names !== undefined && check.isLoading}>
                        Check domains
                      </Submit>
                    </div>
                  )}
                </form>
              ),
            },
            {
              title: 'Set the DNS records',
              children: found ? (
                <Records found={found} ready={ready} />
              ) : (
                <p className="text-muted">
                  Podnest shows here what to set where you manage your domain.
                </p>
              ),
            },
            {
              title: 'Move Podnest',
              children: (
                <>
                  <p className="text-muted">
                    {ready
                      ? 'Podnest gets the certificates first. Then the dashboard is away for a moment. Your sites keep running.'
                      : 'You can do this as soon as both records work.'}
                  </p>
                  <div className="flex">
                    <Button look="warn" disabled={!ready || busy} onClick={() => setOpen(true)}>
                      Move Podnest
                    </Button>
                  </div>
                </>
              ),
            },
          ]}
        />
      </div>
      {open && names && (
        <Ask
          names={names}
          close={() => setOpen(false)}
          started={() => {
            setOpen(false)
            started(names)
          }}
        />
      )}
    </Section>
  )
}

function Records({ found, ready }: { found: OwnName[]; ready: boolean }) {
  return (
    <>
      <p className="text-muted">
        {ready
          ? 'Both names lead to this server.'
          : 'Add these records where you manage your domain. This page checks again by itself. New records can take a few minutes.'}
      </p>
      <Table
        label="DNS records"
        rows={found}
        id={({ name }) => name}
        empty="No records."
        columns={[
          {
            title: 'Name',
            cell: ({ name }) => (
              <>
                <span className="font-mono">{recordNames(name)[0]}</span>
                <span className="block font-normal text-muted">{name}</span>
              </>
            ),
          },
          { title: 'Type', cell: ({ kind }) => kind ?? 'A', wideOnly: true },
          {
            title: 'Value',
            wideOnly: true,
            cell: ({ value, name }) =>
              value ? (
                <Copy text={value} label={`the value for ${name}`} />
              ) : (
                'This server’s address'
              ),
          },
          {
            title: 'Status',
            cell: ({ ok, name }) => (
              <Status
                quiet
                look={ok ? 'live' : 'building'}
                announce={`${name}: ${ok ? 'Works' : 'Waiting for DNS'}`}
              >
                {ok ? 'Works' : 'Waiting for DNS'}
              </Status>
            ),
          },
        ]}
      />
      {found.map(
        ({ name, kind, value, problem }) =>
          problem && (
            <div key={name} className="flex flex-col gap-2">
              <p className="wrap-anywhere text-muted">{problem}</p>
              {value && (
                <div className="md:hidden">
                  <Copy text={value} label={`the ${kind} record for ${name}`} />
                </div>
              )}
            </div>
          ),
      )}
    </>
  )
}

function Ask(props: { names: Names; close: () => void; started: () => void }) {
  const { names, close, started } = props
  const plan = api.useQuery(
    'post',
    '/system/domains',
    { params: { query: { plan: true } }, body: names },
    { retry: false, staleTime: 0, gcTime: 0 },
  )
  const move = api.useMutation('post', '/system/domains', { onSuccess: started })
  const warnings = plan.data && 'change' in plan.data ? plan.data.change.warnings : []
  return (
    <Confirm
      look="warn"
      title={`Move Podnest to ${names.dashboard_domain}?`}
      action="Move Podnest"
      pending={plan.data === undefined || move.isPending}
      error={move.error ?? plan.error}
      onConfirm={() => move.mutate({ body: names })}
      close={close}
    >
      <p>
        The old addresses of the dashboard and of your apps stop. Apps get new ones below{' '}
        {names.apps_domain}.
      </p>
      {warnings.length > 0 && (
        <ul className="flex list-disc flex-col gap-2 pl-5">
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

const Address = ({ text }: { text: string | null | undefined }) =>
  text ? (
    <span className="font-mono" title={text}>
      {text}
    </span>
  ) : (
    'Not set'
  )
