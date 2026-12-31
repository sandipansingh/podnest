import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Limit, NewLimit, Team } from '../../api/schema'
import { Button, Empty, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useProjects, useRefresh } from '../projects/data'
import { type Amounts, amountsInWords, changedAmounts, readAmounts } from './amounts'
import { useAllEnvironments, useAllServices, useLimits } from './data'
import { List, Section } from './parts'

/** Something that can have a limit. */
type Scope = {
  type: NewLimit['scope_type']
  id: string
  name: string
  place?: { team_id: string; project_id?: string; environment_id?: string }
}

/** The team and everything in it that this person sees. */
function useScopes(team: Team) {
  const projects = useProjects()
  const environments = useAllEnvironments()
  const services = useAllServices()
  const team_id = team.id
  const scopes: Scope[] = [{ type: 'team', id: team_id, name: 'The whole team' }]
  for (const project of projects.data ?? []) {
    if (project.team_id !== team_id) continue
    const project_id = project.id
    scopes.push({
      type: 'project',
      id: project_id,
      name: project.name,
      place: { team_id, project_id },
    })
    for (const environment of environments.data ?? []) {
      if (environment.project_id !== project_id) continue
      const place = { team_id, project_id, environment_id: environment.id }
      const name = `${project.name} / ${environment.name}`
      scopes.push({ type: 'environment', id: environment.id, name, place })
      for (const service of services.data ?? []) {
        if (service.environment_id !== environment.id) continue
        scopes.push({ type: 'service', id: service.id, name: `${name} / ${service.name}`, place })
      }
    }
  }
  return {
    scopes,
    error: projects.error ?? environments.error ?? services.error,
    ready: Boolean(projects.data && environments.data && services.data),
  }
}

export default function Limits({ team }: { team: Team }) {
  const limits = useLimits()
  const { scopes, error, ready } = useScopes(team)
  const refresh = useRefresh()
  const can = useCan()
  const [adding, setAdding] = useState(false)
  const create = api.useMutation('post', '/limits', {
    onSuccess: async (answer) => {
      offerUndo('The limit was set.', answer)
      await refresh()
      setAdding(false)
    },
  })
  const taken = new Set(limits.data?.map((limit) => limit.scope_id))
  // The limit of a whole team belongs to the install, so the server decides about that one.
  const free = scopes.filter((scope) => !taken.has(scope.id) && can('limits.create', scope.place))
  return (
    <Section
      title="Limits"
      actions={
        ready &&
        free.length > 0 &&
        !adding && (
          <Button look="plain" onClick={() => setAdding(true)}>
            Set a limit
          </Button>
        )
      }
    >
      <p className="text-muted">
        The most that something may use together. What runs already goes on, and a lower limit
        counts for the next change. Limits for disk space are planned.
      </p>
      <Problem error={error} />
      {adding && (
        <AmountsForm
          action="Set limit"
          pending={create.isPending}
          error={create.error}
          send={(amounts, form) => {
            const scope = free.find((one) => one.id === form.get('scope_id'))
            if (!scope) return
            create.mutate({ body: { scope_type: scope.type, scope_id: scope.id, ...amounts } })
          }}
          close={() => {
            create.reset()
            setAdding(false)
          }}
        >
          <Select
            label="For"
            name="scope_id"
            hint="Only the owner of this install sets the limit of a whole team."
            error={create.error}
          >
            {free.map((scope) => (
              <option key={scope.id} value={scope.id}>
                {scope.name}
              </option>
            ))}
          </Select>
        </AmountsForm>
      )}
      <Load query={limits}>
        {(items) => {
          const here = items.flatMap((limit) => {
            const scope = scopes.find((one) => one.id === limit.scope_id)
            return scope ? [{ limit, scope }] : []
          })
          if (!ready && !error) return <p className="text-muted">Loading…</p>
          if (here.length === 0) return <Empty>There are no limits.</Empty>
          return (
            <List>
              {here.map(({ limit, scope }) => (
                <li key={limit.id} className="px-4 py-3">
                  <Row limit={limit} scope={scope} />
                </li>
              ))}
            </List>
          )
        }}
      </Load>
    </Section>
  )
}

type AmountsFormProps = {
  amounts?: Amounts
  action: string
  pending: boolean
  error: unknown
  send: (amounts: Amounts, form: FormData) => void
  close: () => void
  children?: React.ReactNode
}

function AmountsForm({ amounts, error, ...props }: AmountsFormProps) {
  const cores = typeof amounts?.cpu_milli === 'number' ? amounts.cpu_milli / 1000 : undefined
  return (
    <form
      className="flex max-w-sm flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        props.send(readAmounts(form), form)
      }}
    >
      {props.children}
      <p className="text-muted">Leave a field empty for no limit.</p>
      <Field
        label="Processor cores"
        name="cpu_milli"
        type="number"
        min="0.001"
        step="0.001"
        defaultValue={cores}
        error={error}
      />
      <Field
        label="Memory in MB"
        name="memory_mb"
        type="number"
        min="1"
        step="1"
        defaultValue={amounts?.memory_mb ?? undefined}
        error={error}
      />
      <Field
        label="Number of apps and services"
        name="services_max"
        type="number"
        min="0"
        step="1"
        defaultValue={amounts?.services_max ?? undefined}
        error={error}
      />
      <Problem error={error} fields={['scope_id', 'cpu_milli', 'memory_mb', 'services_max']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={props.pending}>
          {props.action}
        </Button>
        <Button look="plain" onClick={props.close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

function Row({ limit, scope }: { limit: Limit; scope: Scope }) {
  const [open, setOpen] = useState<'change' | 'delete'>()
  const refresh = useRefresh()
  const can = useCan()
  const params = { path: { id: limit.id } }
  const done = (text: string) => async (answer: unknown) => {
    offerUndo(text, answer)
    await refresh()
    setOpen(undefined)
  }
  const change = api.useMutation('patch', '/limits/{id}', {
    onSuccess: done('The limit was changed.'),
  })
  const remove = api.useMutation('delete', '/limits/{id}', {
    onSuccess: done('The limit was removed.'),
  })
  const close = () => {
    change.reset()
    remove.reset()
    setOpen(undefined)
  }
  if (open === 'change') {
    return (
      <AmountsForm
        amounts={limit}
        action="Save limit"
        pending={change.isPending}
        error={change.error}
        send={(next) => change.mutate({ params, body: changedAmounts(limit, next) })}
        close={close}
      >
        <h3 className="font-medium break-words">{scope.name}</h3>
      </AmountsForm>
    )
  }
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="mr-auto min-w-0">
        <h3 className="font-medium break-words">{scope.name}</h3>
        <p className="text-muted">At most {amountsInWords(limit).join(', ')}.</p>
      </div>
      {can('limits.update', scope.place) && (
        <Button
          look="plain"
          aria-label={`Change the limit of ${scope.name}`}
          onClick={() => setOpen('change')}
        >
          Change
        </Button>
      )}
      {can('limits.delete', scope.place) && (
        <Button
          look="plain"
          aria-label={`Remove the limit of ${scope.name}`}
          onClick={() => setOpen('delete')}
        >
          Remove
        </Button>
      )}
      {open === 'delete' && (
        <Confirm
          title={`Remove the limit of ${scope.name}?`}
          action="Remove limit"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p>It may then use as much as the limits around it and the server allow.</p>
        </Confirm>
      )}
    </div>
  )
}
