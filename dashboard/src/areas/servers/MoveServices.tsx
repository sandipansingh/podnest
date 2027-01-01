import { useMutation } from '@tanstack/react-query'
import {
  type Dispatch,
  type FormEvent,
  type SetStateAction,
  useEffect,
  useRef,
  useState,
} from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import { useFeatures } from '../../api/features'
import type { Server, Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Check, Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { Window } from '../../ui/Window'
import { warningsOf } from '../copies/plan'
import { Warnings } from '../copies/Warnings'
import { useProjects, useRefresh } from '../projects/data'
import { useServers } from './data'
import { canTake, databasesFirst, inSentence, movableFrom, type ProjectHere } from './move'

type Wanted = { services: Service[]; to: Server; old_server_hours: number }
/** What the server says about one of them: what it means, or why it is not possible. */
type Said = { service: Service; answer?: unknown; problem?: string }

/** Asks for each, one after the other. One that is refused does not stop the rest. */
async function askAll({ services, to, old_server_hours }: Wanted, plan: boolean) {
  const all: Said[] = []
  for (const service of databasesFirst(services)) {
    try {
      // oxlint-disable-next-line no-await-in-loop -- They must be queued in this order.
      const { data } = await client.POST('/services/{id}/move', {
        params: { path: { id: service.id }, query: plan ? { plan } : {} },
        body: { server_id: to.id, old_server_hours },
      })
      all.push({ service, answer: data })
    } catch (error) {
      all.push({ service, problem: error instanceof Error ? error.message : 'It did not work.' })
    }
  }
  return all
}

const count = (services: unknown[]) =>
  services.length === 1 ? '1 service' : `${services.length} services`

/** Moves several services away from a server at once, such as before it goes. */
export function MoveServices({ server, services }: { server: Server; services: Service[] }) {
  const can = useCan()
  const { has } = useFeatures()
  const projects = useProjects()
  const servers = useServers()
  const [open, setOpen] = useState(false)
  const here = movableFrom(server.id, services, projects.data ?? [], can)
  const targets = (servers.data ?? []).filter(({ id }) => id !== server.id)
  const offered = has('move_app') || has('move_data')
  // The window stays while it is open, also when the last service has left.
  if (!open && (!offered || here.length === 0 || targets.length === 0)) return null
  return (
    <>
      <Button look="plain" onClick={() => setOpen(true)}>
        Move services
      </Button>
      {open && (
        <Moves
          server={server}
          services={services}
          here={here}
          targets={targets}
          close={() => setOpen(false)}
        />
      )}
    </>
  )
}

type ChooseProps = { server: Server; here: ProjectHere[]; targets: Server[]; close: () => void }

function Moves({ services, ...choose }: ChooseProps & { services: Service[] }) {
  const { close } = choose
  // Kept here, so that Back leads to the same ticks.
  const [chosen, setChosen] = useState<string[]>([])
  const refresh = useRefresh()
  const started = useRef(false)
  const look = useMutation({
    mutationFn: async (wanted: Wanted) => ({ wanted, said: await askAll(wanted, true) }),
  })
  const move = useMutation({
    mutationFn: (wanted: Wanted) => askAll(wanted, false),
    onSettled: () => {
      started.current = false
      void refresh()
    },
  })
  if (move.data) {
    const { to } = look.data!.wanted
    return <Progress said={move.data} to={to} services={services} close={close} />
  }
  if (look.data) {
    const { wanted, said } = look.data
    const ready = said.filter(({ problem }) => !problem)
    return (
      <Window
        wide
        title={
          ready.length > 0
            ? `Move ${count(ready)} to ${inSentence(wanted.to.name)}?`
            : 'None of them can move'
        }
        close={close}
      >
        <div className="flex max-h-[60vh] flex-col gap-5 overflow-y-auto">
          <Refused title="These cannot move now" said={said} />
          {ready.map(({ service, answer }) => (
            <section key={service.id} aria-label={service.name} className="flex flex-col gap-1">
              <h3 className="font-medium wrap-anywhere">{service.name}</h3>
              {warningsOf(answer).length > 0 && <Warnings answer={answer} />}
            </section>
          ))}
        </div>
        {ready.length > 1 && (
          <p className="text-muted">
            They move one after the other, databases first. Until both have moved, an app and its
            database cannot reach each other by name. A warning above can also name a service that
            moves too.
          </p>
        )}
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" disabled={move.isPending} onClick={() => look.reset()}>
            Back
          </Button>
          {ready.length > 0 && (
            <Button
              look="warn"
              disabled={move.isPending}
              onClick={() => {
                // A double click comes before the button is disabled.
                if (started.current) return
                started.current = true
                move.mutate({ ...wanted, services: ready.map(({ service }) => service) })
              }}
            >
              {`Move ${count(ready)}`}
            </Button>
          )}
        </div>
      </Window>
    )
  }
  return (
    <Choose
      {...choose}
      chosen={chosen}
      setChosen={setChosen}
      looking={look.isPending}
      look={look.mutate}
    />
  )
}

function Refused({ title, said }: { title: string; said: Said[] }) {
  const refused = said.filter(({ problem }) => problem)
  if (refused.length === 0) return null
  return (
    <section aria-label={title} className="flex flex-col gap-2">
      <h3 className="font-medium">{title}</h3>
      <ul className="flex flex-col gap-2">
        {refused.map(({ service, problem }) => (
          <li key={service.id} className="wrap-anywhere">
            {service.name}
            <p className="text-muted">{problem}</p>
          </li>
        ))}
      </ul>
    </section>
  )
}

type Look = {
  chosen: string[]
  setChosen: Dispatch<SetStateAction<string[]>>
  looking: boolean
  look: (wanted: Wanted) => void
}

function Choose({
  server,
  here,
  targets,
  close,
  chosen,
  setChosen,
  looking,
  look,
}: ChooseProps & Look) {
  const all = here.flatMap(({ services }) => services)
  // One can go while the window is open.
  const wanted = all.filter(({ id }) => chosen.includes(id))
  const turn = (ids: string[], on: boolean) =>
    setChosen((before) => [...before.filter((id) => !ids.includes(id)), ...(on ? ids : [])])
  const send = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    const to = targets.find(({ id }) => id === form.get('server_id'))
    if (!to || wanted.length === 0) return
    look({ services: wanted, to, old_server_hours: Number(form.get('old_server_hours')) })
  }
  return (
    <Window title={`Move services from ${inSentence(server.name)}`} close={close}>
      <form className="flex flex-col gap-5" onSubmit={send}>
        <div className="flex max-h-72 flex-col gap-4 overflow-y-auto">
          {here.map(({ project, services }) => {
            const ids = services.map(({ id }) => id)
            return (
              <fieldset key={project.id} className="flex flex-col gap-2">
                <legend className="sr-only">{project.name}</legend>
                <Check
                  label={`All of ${project.name}`}
                  checked={ids.every((id) => chosen.includes(id))}
                  onChange={({ target }) => turn(ids, target.checked)}
                />
                <div className="flex flex-col gap-2 pl-6">
                  {services.map(({ id, name }) => (
                    <Check
                      key={id}
                      label={name}
                      checked={chosen.includes(id)}
                      onChange={({ target }) => turn([id], target.checked)}
                    />
                  ))}
                </div>
              </fieldset>
            )
          })}
        </div>
        <Select label="Move to" name="server_id" required>
          {targets.map((one) => (
            <option key={one.id} value={one.id} disabled={!canTake(one)}>
              {canTake(one) ? one.name : `${one.name} (not online)`}
            </option>
          ))}
        </Select>
        <Select
          label={`Keep them on ${inSentence(server.name)} too`}
          name="old_server_hours"
          defaultValue="24"
          hint="An app goes on running there until its addresses lead to the new server for everybody. Of what keeps data, only a copy of the data stays."
        >
          <option value="0">Not at all</option>
          <option value="1">For an hour</option>
          <option value="24">For a day</option>
          <option value="72">For 3 days</option>
          <option value="168">For a week</option>
        </Select>
        <div className="flex justify-end gap-2">
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={looking || wanted.length === 0 || !targets.some(canTake)}>
            Continue
          </Button>
        </div>
      </form>
    </Window>
  )
}

type ProgressProps = { said: Said[]; to: Server; services: Service[]; close: () => void }

function Progress({ said, to, services, close }: ProgressProps) {
  const queued = said.filter(({ problem }) => !problem)
  return (
    <Window title={`Moving to ${inSentence(to.name)}`} close={close}>
      <ul className="flex max-h-[50vh] flex-col gap-3 overflow-y-auto">
        {queued.map(({ service }) => (
          <OneMove
            key={service.id}
            service={service}
            there={services.some(({ id, server_id }) => id === service.id && server_id === to.id)}
          />
        ))}
      </ul>
      <Refused title="These were not moved" said={said} />
      <p className="text-muted">
        You can close this. Each one only moves when it works on the new server, and its settings
        say how it went. Then lead its addresses there.
      </p>
      <div className="flex justify-end">
        <Button onClick={close}>Close</Button>
      </div>
    </Window>
  )
}

function OneMove({ service, there }: { service: Service; there: boolean }) {
  const refresh = useRefresh()
  const { data, error, isFetchedAfterMount } = api.useQuery(
    'get',
    '/services/{id}/move',
    { params: { path: { id: service.id } } },
    {
      refetchInterval: ({ state }) => (state.data && state.data.state !== 'moving' ? false : 3_000),
    },
  )
  // What was read before says nothing about this move.
  const state = isFetchedAfterMount ? data : undefined
  const ended = state !== undefined && !state.state
  useEffect(() => {
    if (ended) void refresh()
  }, [ended, refresh])
  const [look, word] =
    state?.state === 'failed'
      ? (['failed', 'Did not move'] as const)
      : ended && there
        ? (['live', 'Moved'] as const)
        : (['building', 'Moving'] as const)
  return (
    <li aria-label={service.name} className="flex flex-col gap-1">
      <div className="flex items-center justify-between gap-4">
        <span className="min-w-0 truncate">{service.name}</span>
        <Status look={look}>{word}</Status>
      </div>
      {state?.error && <p className="wrap-anywhere text-muted">{state.error}</p>}
      <Problem error={error} />
    </li>
  )
}
