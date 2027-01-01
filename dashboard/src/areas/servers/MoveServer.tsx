import { useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import { useFeatures } from '../../api/features'
import type { Server, Service } from '../../api/schema'
import { Button, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { Window } from '../../ui/Window'
import { useLookFirst } from '../copies/data'
import { Warnings } from '../copies/Warnings'
import { useRefresh } from '../projects/data'
import { useServers } from './data'
import { canTake, inSentence, targetsFor } from './move'

type Props = { service: Service; team_id: string }

/** Moves a service to another server, on its settings. The server says first what that means. */
export function MoveServer({ service, team_id }: Props) {
  const can = useCan()
  const { has } = useFeatures()
  const servers = useServers()
  const place = {
    team_id,
    project_id: service.project_id,
    environment_id: service.environment_id,
  }
  const refresh = useRefresh()
  const { data: move } = api.useQuery(
    'get',
    '/services/{id}/move',
    { params: { path: { id: service.id } } },
    { refetchInterval: ({ state }) => (state.data?.state === 'moving' ? 3_000 : false) },
  )
  const moving = move?.state === 'moving'
  // It runs somewhere else after a move, so everything about it is read again.
  useEffect(() => {
    if (moving) return () => void refresh()
  }, [moving, refresh])
  const all = servers.data ?? []
  const targets = targetsFor(all, service.server_id, team_id)
  const rights = ['services.update', ...(service.kind === 'database' ? ['databases.update'] : [])]
  if (!rights.every((right) => can(right, place)) || targets.length === 0) return null
  // Only the server knows whether an app keeps data. It says so before a move starts.
  const offered = has('move_data') || (service.kind === 'app' && has('move_app'))
  if (!offered && !move?.state) return null
  const from = all.find(({ id }) => id === service.server_id)
  const to = all.find(({ id }) => id === move?.server_id)
  return (
    <Section title="Server">
      <Panel>
        {moving ? (
          <Moving from={from} to={to} />
        ) : (
          <>
            {move?.state === 'failed' && <Failed from={from} to={to} error={move.error} />}
            {offered && (
              <Choose service={service} from={from} targets={targets} moved={refresh} />
            )}
          </>
        )}
      </Panel>
    </Section>
  )
}

const nameOf = (server: Server | undefined, unknown = 'its server') =>
  server ? inSentence(server.name) : unknown

type Way = { from: Server | undefined; to: Server | undefined }

function Moving({ from, to }: Way) {
  const there = nameOf(to, 'the other server')
  return (
    <div className="flex flex-col items-start gap-2">
      <Status look="building" announce={`Moving to ${there}`}>
        {`Moving to ${there}`}
      </Status>
      <p className="text-muted">
        It only moves when it works on {there}. Otherwise it goes on running on {nameOf(from)}. You
        can close this page.
      </p>
    </div>
  )
}

function Failed({ from, to, error }: Way & { error?: string | null }) {
  return (
    <div className="mb-4 flex flex-col items-start gap-2">
      <Status look="failed">{`Did not move to ${nameOf(to, 'the other server')}`}</Status>
      <p className="wrap-anywhere">{error ?? 'Podnest does not know why.'}</p>
      <p className="text-muted">It is still on {nameOf(from)}.</p>
    </div>
  )
}

type ChooseProps = {
  service: Service
  from: Server | undefined
  targets: Server[]
  moved: () => Promise<void>
}

function Choose({ service, from, targets, moved }: ChooseProps) {
  const [open, setOpen] = useState(false)
  const move = useLookFirst({
    send: (body: { server_id: string; old_server_hours: number }, query) =>
      client.POST('/services/{id}/move', { params: { path: { id: service.id }, query }, body }),
    text: () => `${service.name} is moving.`,
    done: async () => {
      setOpen(false)
      await moved()
    },
  })
  const close = () => {
    move.close()
    setOpen(false)
  }
  const { seen } = move
  const keepsData = service.kind !== 'app'
  return (
    <div className="flex flex-wrap items-center justify-between gap-4">
      <div>
        <p>
          It runs on <span className="font-medium">{nameOf(from)}</span>.
        </p>
        <p className="text-muted">You see what a move means before it starts.</p>
      </div>
      <Button look="warn-soft" onClick={() => setOpen(true)}>
        Move to another server
      </Button>
      {open && !seen && (
        <Window title={`Move ${service.name} to another server`} close={close}>
          <form
            className="flex flex-col gap-5"
            onSubmit={(event) => {
              event.preventDefault()
              const form = new FormData(event.currentTarget)
              move.look({
                server_id: String(form.get('server_id')),
                old_server_hours: Number(form.get('old_server_hours')),
              })
            }}
          >
            <Select label="Move to" name="server_id" required error={move.problem}>
              {targets.map((server) => (
                <option key={server.id} value={server.id} disabled={!canTake(server)}>
                  {canTake(server) ? server.name : `${server.name} (not online)`}
                </option>
              ))}
            </Select>
            <Select
              label={
                keepsData
                  ? `Keep a copy of the data on ${nameOf(from)}`
                  : `Keep it on ${nameOf(from)} too`
              }
              name="old_server_hours"
              defaultValue="24"
              hint={
                keepsData
                  ? 'Nothing runs there. The copy is removed after that time.'
                  : 'Until its addresses lead to the new server for everybody. If the app has volumes, only a copy of the data stays there.'
              }
              error={move.problem}
            >
              <option value="0">Not at all</option>
              <option value="1">For an hour</option>
              <option value="24">For a day</option>
              <option value="72">For 3 days</option>
              <option value="168">For a week</option>
            </Select>
            <Problem error={move.problem} fields={['server_id', 'old_server_hours']} />
            <div className="flex justify-end gap-2">
              <Button look="plain" onClick={close}>
                Cancel
              </Button>
              <Button type="submit" disabled={move.looking || !targets.some(canTake)}>
                Continue
              </Button>
            </div>
          </form>
        </Window>
      )}
      {seen && (
        <Confirm
          title={`Move ${service.name} to ${nameOf(targets.find(({ id }) => id === seen.body.server_id))}?`}
          action="Move it"
          look="warn"
          pending={move.changing}
          error={move.changeProblem}
          onConfirm={move.confirm}
          close={close}
        >
          <Warnings answer={seen.answer} />
        </Confirm>
      )}
    </div>
  )
}
