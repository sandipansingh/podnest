import { Pencil, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Limit, NewLimit, Team } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { Table } from '../../ui/Table'
import { BarActions } from '../../ui/Trail'
import { useProjects, useRefresh } from '../projects/data'
import { AppDefaults } from './AppDefaults'
import { type Amounts, amountsInWords, changedAmounts, readAmounts } from './amounts'
import { useAllEnvironments, useAllServices, useLimits } from './data'
import { FormWindow, IconButton, Named, Section } from './parts'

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

const KINDS: Record<Scope['type'], string> = {
  team: 'Team',
  project: 'Project',
  environment: 'Environment',
  service: 'App or service',
}

const FIELDS = ['scope_id', 'cpu_milli', 'memory_mb', 'services_max']

export default function Limits({ team }: { team: Team }) {
  return (
    <div className="flex flex-col gap-8">
      <Most team={team} />
      <AppDefaults team={team} />
    </div>
  )
}

/** The most that something may use together. */
function Most({ team }: { team: Team }) {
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
      about="The most that something may use together. What runs already goes on, and a lower limit counts for the next change. Limits for disk space are planned."
    >
      {ready && free.length > 0 && (
        <BarActions>
          <Button onClick={() => setAdding(true)}>Set a limit</Button>
        </BarActions>
      )}
      <Problem error={error} />
      {adding && (
        <FormWindow
          title="Set a limit"
          action="Set limit"
          pending={create.isPending}
          error={create.error}
          fields={FIELDS}
          send={(form) => {
            const scope = free.find((one) => one.id === form.get('scope_id'))
            if (!scope) return
            create.mutate({
              body: { scope_type: scope.type, scope_id: scope.id, ...readAmounts(form) },
            })
          }}
          close={() => {
            create.reset()
            setAdding(false)
          }}
        >
          <Select
            ref={focus}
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
          <AmountFields error={create.error} />
        </FormWindow>
      )}
      <Load query={limits}>
        {(items) => {
          const here = items.flatMap((limit) => {
            const scope = scopes.find((one) => one.id === limit.scope_id)
            return scope ? [{ limit, scope }] : []
          })
          if (!ready && !error) return <p className="text-muted">Loading…</p>
          return (
            <Table
              label="Limits"
              rows={here}
              id={({ limit }) => limit.id}
              empty="There are no limits. Everything may use what its server has."
              columns={[
                {
                  title: 'For',
                  cell: ({ limit, scope }) => (
                    <Named about={<span className="md:hidden">{inOneLine(limit)}</span>}>
                      {scope.name}
                    </Named>
                  ),
                },
                {
                  title: 'Kind',
                  wideOnly: true,
                  cell: ({ scope }) => <span className="text-muted">{KINDS[scope.type]}</span>,
                },
                {
                  title: 'Processor',
                  wideOnly: true,
                  right: true,
                  cell: ({ limit }) => <Amount text={amountsInWords(limit).cpu} />,
                },
                {
                  title: 'Memory',
                  wideOnly: true,
                  right: true,
                  cell: ({ limit }) => <Amount text={amountsInWords(limit).memory} />,
                },
                {
                  title: 'Apps and services',
                  right: true,
                  wideOnly: true,
                  cell: ({ limit }) => <Amount text={amountsInWords(limit).services} />,
                },
              ]}
              actions={(row) => <Actions {...row} />}
            />
          )
        }}
      </Load>
    </Section>
  )
}

/** For a phone, which has no room for the columns. */
function inOneLine(limit: Limit) {
  const { cpu, memory, services } = amountsInWords(limit)
  return [cpu, memory, services && `${services} apps and services`].filter(Boolean).join(', ')
}

const Amount = ({ text }: { text?: string }) =>
  text ? (
    <span className="whitespace-nowrap">{text}</span>
  ) : (
    <span className="text-muted">No limit</span>
  )

function AmountFields({ amounts, error }: { amounts?: Amounts; error: unknown }) {
  const cores = typeof amounts?.cpu_milli === 'number' ? amounts.cpu_milli / 1000 : undefined
  return (
    <>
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
    </>
  )
}

function Actions({ limit, scope }: { limit: Limit; scope: Scope }) {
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
  return (
    <>
      {can('limits.update', scope.place) && (
        <IconButton
          icon={Pencil}
          label={`Change the limit of ${scope.name}`}
          onClick={() => setOpen('change')}
        />
      )}
      {can('limits.delete', scope.place) && (
        <IconButton
          look="danger-soft"
          icon={Trash2}
          label={`Remove the limit of ${scope.name}`}
          onClick={() => setOpen('delete')}
        />
      )}
      {open === 'change' && (
        <FormWindow
          title={`Change the limit of ${scope.name}`}
          action="Save limit"
          pending={change.isPending}
          error={change.error}
          fields={FIELDS}
          send={(form) => change.mutate({ params, body: changedAmounts(limit, readAmounts(form)) })}
          close={close}
        >
          <AmountFields amounts={limit} error={change.error} />
        </FormWindow>
      )}
      {open === 'delete' && (
        <Confirm
          look="danger"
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
    </>
  )
}
