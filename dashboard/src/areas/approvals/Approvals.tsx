import { useInfiniteQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Bot, KeyRound } from 'lucide-react'
import { useState } from 'react'
import { client } from '../../api/client'
import type { Plan } from '../../api/schema'
import { Button, Load, Screen } from '../../ui'
import { Status } from '../../ui/Status'
import { Table } from '../../ui/Table'
import { Choices } from '../../ui/Tabs'
import { Exact } from '../history/Changes'
import { actionInWords } from '../history/words'
import { Face, Named, When } from '../teams/parts'
import { asker, STATES } from './plan'

type State = Plan['state']

const TABS: { id: State | 'all'; title: string }[] = [
  { id: 'waiting', title: 'Waiting' },
  { id: 'approved', title: 'Approved' },
  { id: 'rejected', title: 'Turned down' },
  { id: 'failed', title: 'Not done' },
  { id: 'expired', title: 'Too old' },
  { id: 'all', title: 'All' },
]

export default function Approvals() {
  const [tab, setTab] = useState<State | 'all'>('waiting')
  const state = tab === 'all' ? undefined : tab
  const plans = useInfiniteQuery({
    queryKey: ['get', '/plans', state],
    queryFn: async ({ pageParam: after }) =>
      (await client.GET('/plans', { params: { query: { limit: 50, after, state } } })).data!,
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.next ?? undefined,
    // An AI may ask at any moment.
    refetchInterval: 10_000,
  })
  return (
    <Screen
      title="Approvals"
      about="When an AI wants to change something risky, it waits here until a person has looked at it."
    >
      <Choices label="Show" choices={TABS} chosen={tab} choose={setTab} />
      <Load query={plans}>
        {({ pages }) => (
          <Table
            label="Approvals"
            rows={pages.flatMap((page) => page.items)}
            id={(plan) => plan.id}
            empty={state === 'waiting' ? 'Nothing waits for you.' : 'There are none.'}
            columns={[
              {
                title: 'Change',
                cell: (plan) => (
                  <Named
                    icon={<Face icon={plan.actor_type === 'mcp' ? Bot : KeyRound} />}
                    about={asker(plan)}
                  >
                    <Link to={`/approvals/${plan.id}`} className="hover:underline">
                      {actionInWords(plan.action)}:{' '}
                      <Exact text={plan.target_name ?? plan.target_id ?? ''} />
                    </Link>
                  </Named>
                ),
              },
              {
                title: 'Project',
                wideOnly: true,
                cell: (plan) =>
                  plan.project_name ? (
                    <Exact text={plan.project_name} />
                  ) : (
                    <span className="text-muted">None</span>
                  ),
              },
              {
                title: 'When',
                wideOnly: true,
                cell: (plan) => (
                  <span className="text-muted">
                    {plan.state === 'waiting' && 'ends '}
                    <When at={plan.decided_at ?? plan.expires_at} />
                  </span>
                ),
              },
              {
                title: 'Status',
                cell: ({ state: now }) => (
                  <Status look={STATES[now].look}>
                    {TABS.find(({ id }) => id === now)?.title ?? now}
                  </Status>
                ),
              },
            ]}
          />
        )}
      </Load>
      {plans.hasNextPage && (
        <Button
          look="plain"
          className="self-start"
          disabled={plans.isFetchingNextPage}
          onClick={() => plans.fetchNextPage()}
        >
          Show older ones
        </Button>
      )}
    </Screen>
  )
}
