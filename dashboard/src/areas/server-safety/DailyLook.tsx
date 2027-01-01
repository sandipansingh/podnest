import { useState } from 'react'
import { api } from '../../api/client'
import { useFeatures } from '../../api/features'
import { Button, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import { Part } from './Part'

type Props = { serverId: string; on: boolean; canUpdate: boolean }

/** Whether Podnest looks every day, and tells what waits. */
export function DailyLook({ serverId, on, canUpdate }: Props) {
  const refresh = useRefresh()
  const { has } = useFeatures()
  const [asking, ask] = useState(false)
  const params = { path: { id: serverId } }
  const change = api.useMutation('put', '/servers/{id}/safety/daily-look', {
    onSuccess: async (answer) => {
      ask(false)
      offerUndo(`The daily look was switched ${on ? 'off' : 'on'}.`, answer)
      await refresh()
    },
  })
  if (!on && !(canUpdate && has('system_updates'))) return null
  const set = () => change.mutate({ params, body: { on: !on } })
  return (
    <Part title={`Look every day: ${on ? 'on' : 'off'}`}>
      <p className="text-muted">
        Podnest tells you when security updates have waited for 3 days, or when the server needs a
        restart. It installs nothing.
      </p>
      {!asking && <Problem error={change.error} />}
      <div>
        <Button
          look={on ? 'warn-soft' : 'go-soft'}
          disabled={change.isPending}
          onClick={() => (on ? set() : ask(true))}
        >
          {on ? 'Switch off' : 'Switch on'}
        </Button>
      </div>
      {asking && (
        <Ask
          serverId={serverId}
          pending={change.isPending}
          error={change.error}
          onConfirm={set}
          close={() => ask(false)}
        />
      )}
    </Part>
  )
}

type AskProps = {
  serverId: string
  pending: boolean
  error: unknown
  onConfirm: () => void
  close: () => void
}

/** The server says what it means, which is more on Podnest's own server. */
function Ask({ serverId, pending, error, ...confirm }: AskProps) {
  const plan = api.useQuery(
    'put',
    '/servers/{id}/safety/daily-look',
    { params: { path: { id: serverId }, query: { plan: true } }, body: { on: true } },
    { retry: false, staleTime: 0, gcTime: 0 },
  )
  const warnings = plan.data && 'change' in plan.data ? plan.data.change.warnings : []
  return (
    <Confirm
      look="go"
      title="Look at this server every day?"
      action="Switch it on"
      pending={plan.data === undefined || pending}
      error={error ?? plan.error}
      {...confirm}
    >
      {plan.isPending && <p className="text-muted">Loading…</p>}
      {warnings.map((warning) => (
        <p key={warning}>{warning}</p>
      ))}
    </Confirm>
  )
}
