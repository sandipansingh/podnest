import { useParams } from '@tanstack/react-router'
import { TriangleAlert } from 'lucide-react'
import type { ReactNode } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Plan } from '../../api/schema'
import { Button, Load, Panel, Problem, Screen } from '../../ui'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { BarActions } from '../../ui/Trail'
import { offerUndo } from '../../ui/changes'
import { Changes, Exact } from '../history/Changes'
import { actionInWords } from '../history/words'
import { useRefresh } from '../projects/data'
import { Trail } from '../projects/tabs'
import { Section, time, When } from '../teams/parts'
import { asker, bringsBackAValue, previewOf, STATES } from './plan'

export default function Approval() {
  const { planId = '' } = useParams({ strict: false }) as { planId?: string }
  const plan = api.useQuery(
    'get',
    '/plans/{id}',
    { params: { path: { id: planId } } },
    // Somebody else may decide it meanwhile.
    { refetchInterval: ({ state }) => (state.data?.state === 'waiting' ? 5_000 : false) },
  )
  return (
    <div>
      <Trail steps={[{ to: '/approvals', title: 'Approvals' }]} />
      <Load query={plan}>{(found) => <Details key={found.id} plan={found} />}</Load>
    </div>
  )
}

/** The name can be the same twice, or made to look like another. The ID never is. */
function Named({ name, id }: { name?: string | null; id?: string | null }) {
  return (
    <>
      {name && (
        <>
          <Exact text={name} />{' '}
        </>
      )}
      {id && <span className="font-mono break-all text-muted">{id}</span>}
    </>
  )
}

function Fact({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="min-w-0">
      <dt className="text-muted">{title}</dt>
      <dd className="wrap-anywhere">{children}</dd>
    </div>
  )
}

function Details({ plan }: { plan: Plan }) {
  const { before, after, warnings } = previewOf(plan)
  const teams = api.useQuery('get', '/me').data?.teams
  const { title, look } = STATES[plan.state]
  return (
    <Screen
      title={actionInWords(plan.action)}
      status={<Status look={look}>{title}</Status>}
      about={
        plan.state === 'waiting' ? (
          <>
            {asker(plan)} wants to do this. The question ends <When at={plan.expires_at} />.
            Approving carries it out at once, and needs the permission for the change itself, too.
          </>
        ) : (
          `${asker(plan)} wanted to do this.${plan.state === 'failed' ? ' Something was in the way.' : ''}`
        )
      }
    >
      <Decide plan={plan} />
      <Panel>
        <dl className="grid gap-x-8 gap-y-5 sm:grid-cols-2 xl:grid-cols-4">
          <Fact title="Item">
            <Named name={plan.target_name} id={plan.target_id} />
          </Fact>
          <Fact title="Kind">{plan.target_type}</Fact>
          {plan.scope_name && (
            <Fact title="Belongs to">
              <Exact text={plan.scope_name} />
            </Fact>
          )}
          {plan.project_id && (
            <Fact title="Project">
              <Named name={plan.project_name} id={plan.project_id} />
            </Fact>
          )}
          {plan.environment_id && (
            <Fact title="Environment">
              <Named name={plan.environment_name} id={plan.environment_id} />
            </Fact>
          )}
          <Fact title="Team">
            <Named name={teams?.find((team) => team.id === plan.team_id)?.name} id={plan.team_id} />
          </Fact>
          <Fact title="Asked by">
            <Asker plan={plan} />
          </Fact>
          <Fact title="Action">
            <span className="font-mono">{plan.action}</span>
          </Fact>
          {plan.state === 'waiting' && <Fact title="Waits until">{time(plan.expires_at)}</Fact>}
          {plan.decided_at && <Fact title="Decided">{time(plan.decided_at)}</Fact>}
        </dl>
      </Panel>
      {warnings.length > 0 && (
        <Section title="Look out">
          <List>
            {warnings.map((warning) => (
              <Row
                key={warning}
                title={
                  <span className="flex items-start gap-3 font-normal">
                    <TriangleAlert size={16} className="mt-0.5 shrink-0 text-building" />
                    <span>
                      <Exact text={warning} />
                    </span>
                  </span>
                }
              />
            ))}
          </List>
        </Section>
      )}
      <Section title="What changes">
        <Changes before={before} after={after} />
        {bringsBackAValue(plan) && (
          <Panel>
            <p>This brings back an older value, which is not shown.</p>
          </Panel>
        )}
        {plan.hidden_value && plan.state === 'waiting' && <Hidden plan={plan} />}
      </Section>
    </Screen>
  )
}

function Asker({ plan }: { plan: Plan }) {
  const withKey = plan.actor_type === 'mcp' || plan.actor_type === 'api_key'
  const key = api.useQuery(
    'get',
    '/api-keys/{id}',
    { params: { path: { id: plan.actor_id } } },
    { enabled: withKey },
  )
  return (
    <>
      {asker(plan)}
      {withKey && plan.actor_type === 'mcp' && ' with the key'}{' '}
      <Named name={key.data?.name} id={plan.actor_id} />
    </>
  )
}

/** The value is only asked for on purpose. The server writes down who looked. */
function Hidden({ plan }: { plan: Plan }) {
  const can = useCan()
  // `gcTime` forgets the value when this page is closed.
  const reveal = api.useMutation('post', '/plans/{id}/reveal', { gcTime: 0 })
  if (!can('plans.approve', plan)) {
    return (
      <Panel>
        <p>There is a new value, which only someone who may approve this can see.</p>
      </Panel>
    )
  }
  if (reveal.data) {
    return (
      <div className="flex flex-col items-start gap-3">
        <dl className="w-full divide-y divide-line rounded-lg border border-line-strong bg-raised">
          {Object.entries(reveal.data.values).map(([name, value]) => (
            <div key={name} className="px-4 py-3">
              <dt className="text-muted">New {name}</dt>
              <dd className="font-mono break-all">
                <Exact text={value} />
              </dd>
            </div>
          ))}
        </dl>
        <Button look="plain" onClick={() => reveal.reset()}>
          Hide new value
        </Button>
      </div>
    )
  }
  return (
    <>
      <List>
        <Row
          title="There is a new value. Look at it before you approve: it may be a secret."
          about="The history says who looked, but not the value."
        >
          <Button
            look="plain"
            disabled={reveal.isPending}
            onClick={() => reveal.mutate({ params: { path: { id: plan.id } } })}
          >
            Show new value
          </Button>
        </Row>
      </List>
      <Problem error={reveal.error} />
    </>
  )
}

function Decide({ plan }: { plan: Plan }) {
  const can = useCan()
  const refresh = useRefresh()
  const params = { path: { id: plan.id } }
  // A plan that cannot be carried out any more is marked as failed, so errors read it again too.
  const approve = api.useMutation('post', '/plans/{id}/approve', {
    onSuccess: (answer) => offerUndo(`${actionInWords(plan.action)}.`, answer),
    onSettled: refresh,
  })
  const reject = api.useMutation('post', '/plans/{id}/reject', { onSettled: refresh })
  const error = approve.error ?? reject.error
  // Why it was not done stays, also once the plan no longer waits.
  if (plan.state !== 'waiting') return <Problem error={error} />
  if (!can('plans.approve', plan)) {
    return <p className="text-muted">You may look at this, but not approve it.</p>
  }
  const busy = approve.isPending || reject.isPending
  return (
    <>
      <BarActions>
        <Button look="danger-soft" disabled={busy} onClick={() => reject.mutate({ params })}>
          Turn down
        </Button>
        <Button look="go" disabled={busy} onClick={() => approve.mutate({ params })}>
          Approve
        </Button>
      </BarActions>
      <Problem error={error} />
    </>
  )
}
