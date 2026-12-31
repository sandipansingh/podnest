import { useInfiniteQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { client } from '../../api/client'
import type { Plan } from '../../api/schema'
import { Button, Empty, Load, Screen } from '../../ui'
import { Select } from '../../ui/fields'
import { Exact } from '../history/Changes'
import { actionInWords } from '../history/words'
import { time } from '../teams/parts'
import { asker, STATES } from './plan'

type State = Plan['state']

export default function Approvals() {
  const [state, setState] = useState<State | undefined>('waiting')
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
    <Screen title="Approvals">
      <p className="text-muted">
        When an AI wants to change something risky, it waits here until a person has looked at it.
      </p>
      <div className="max-w-60">
        <Select
          label="Show"
          value={state ?? ''}
          onChange={(event) => setState((event.target.value || undefined) as State | undefined)}
        >
          {Object.entries(STATES).map(([value, { title }]) => (
            <option key={value} value={value}>
              {title}
            </option>
          ))}
          <option value="">All</option>
        </Select>
      </div>
      <Load query={plans}>
        {({ pages }) => {
          const items = pages.flatMap((page) => page.items)
          if (items.length === 0) {
            return (
              <Empty>{state === 'waiting' ? 'Nothing waits for you.' : 'There are none.'}</Empty>
            )
          }
          return (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((plan) => (
                <li key={plan.id} className="flex flex-wrap gap-x-4 gap-y-1 px-4 py-3">
                  <Row plan={plan} />
                </li>
              ))}
            </ul>
          )
        }}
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

function Row({ plan }: { plan: Plan }) {
  const { title, color } = STATES[plan.state]
  return (
    <>
      <div className="mr-auto min-w-0">
        <Link to={`/approvals/${plan.id}`} className="font-medium break-words hover:underline">
          {actionInWords(plan.action)}: <Exact text={plan.target_name ?? plan.target_id ?? ''} />
        </Link>
        <p className="break-words text-muted">
          {asker(plan)}
          {plan.project_name && (
            <>
              {' '}
              in <Exact text={plan.project_name} />
            </>
          )}
          {plan.state === 'waiting' && `, until ${time(plan.expires_at)}`}
        </p>
      </div>
      <span className={color}>{title}</span>
    </>
  )
}
