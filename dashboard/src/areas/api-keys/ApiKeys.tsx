import { useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { ApiKey } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select } from '../../ui/fields'
import { readAll, useProjects, useRefresh } from '../projects/data'
import { PermissionPicker } from '../teams/PermissionPicker'
import { List, OnlyOnce, Section, day } from '../teams/parts'
import { inWords } from '../teams/permissions'
import { closeUndo } from '../../ui/undo'
import { expiryOf, isOver } from './expiry'

const limit = 100

const useKeys = () =>
  useQuery({
    queryKey: ['get', '/api-keys', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/api-keys', { params: { query: { limit, after } } })
        return data!
      }),
  })

/** Everybody this person sees, for the names of the keys' owners. */
const usePeople = () =>
  useQuery({
    queryKey: ['get', '/members', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/members', { params: { query: { limit, after } } })
        return data!
      }),
  })

function useTeamNames() {
  const teams = api.useQuery('get', '/me').data?.teams ?? []
  return new Map(teams.map((team) => [team.id, team.name]))
}

export default function ApiKeys() {
  const keys = useKeys()
  const me = api.useQuery('get', '/me')
  const [adding, setAdding] = useState(false)
  const [made, setMade] = useState<{ name: string; token: string }>()
  return (
    <Screen
      title="API keys"
      actions={!adding && <Button onClick={() => setAdding(true)}>New key</Button>}
    >
      <p className="text-muted">
        For the command line, scripts and AI tools. A key can never do more than the person it
        belongs to.
      </p>
      {made && (
        <OnlyOnce
          title={`The new key ${made.name}`}
          label="API key"
          secret={made.token}
          close={() => setMade(undefined)}
        >
          <p>Save it now, for example in a password manager. It is not shown again.</p>
        </OnlyOnce>
      )}
      {adding && (
        <NewKey
          done={(key) => {
            setMade(key)
            setAdding(false)
          }}
          close={() => setAdding(false)}
        />
      )}
      <Load query={keys}>
        {(items) => {
          const mine = items.filter((key) => key.user_id === me.data?.id)
          const others = items.filter((key) => key.user_id !== me.data?.id)
          return (
            <>
              <Section title="Your keys">
                {mine.length === 0 ? <Empty>You have no keys.</Empty> : <Keys keys={mine} own />}
              </Section>
              {others.length > 0 && (
                <Section title="Keys of others in your teams">
                  <Keys keys={others} />
                </Section>
              )}
            </>
          )
        }}
      </Load>
    </Screen>
  )
}

function NewKey(props: {
  done: (key: { name: string; token: string }) => void
  close: () => void
}) {
  const teams = [...useTeamNames()]
  const projects = useProjects()
  const refresh = useRefresh()
  const [team_id, setTeam] = useState(teams[0]?.[0] ?? '')
  const [project_id, setProject] = useState('')
  const [permissions, setPermissions] = useState<string[]>([])
  // `gcTime` forgets the token when this form is closed.
  const create = api.useMutation('post', '/api-keys', {
    gcTime: 0,
    onSuccess: async (answer, sent) => {
      if ('token' in answer) props.done({ name: sent.body.name, token: String(answer.token) })
      await refresh()
    },
  })
  return (
    <Panel>
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          create.mutate({
            body: {
              team_id,
              project_id: project_id || null,
              name: String(form.get('name')),
              permissions,
              expires_at: expiryOf(String(form.get('expires_at')), Date.now()),
              for_ai: form.has('for_ai'),
            },
          })
        }}
      >
        <div className="flex max-w-sm flex-col gap-4">
          <Field
            ref={focus}
            label="Name"
            name="name"
            hint="What it is for, such as Laptop."
            required
            error={create.error}
          />
          {teams.length > 1 && (
            <Select
              label="Team"
              name="team_id"
              value={team_id}
              error={create.error}
              onChange={(event) => {
                setTeam(event.target.value)
                setProject('')
              }}
            >
              {teams.map(([id, name]) => (
                <option key={id} value={id}>
                  {name}
                </option>
              ))}
            </Select>
          )}
          <Problem error={projects.error} />
          <Select
            label="Where"
            name="project_id"
            value={project_id}
            error={create.error}
            onChange={(event) => setProject(event.target.value)}
          >
            <option value="">All projects you can see</option>
            {projects.data
              ?.filter((project) => project.team_id === team_id)
              .map((project) => (
                <option key={project.id} value={project.id}>
                  Only {project.name}
                </option>
              ))}
          </Select>
          <Select label="Works for" name="expires_at" defaultValue="90" error={create.error}>
            <option value="30">30 days</option>
            <option value="90">90 days</option>
            <option value="365">1 year</option>
            <option value="never">Until it is deleted</option>
          </Select>
          <Check
            name="for_ai"
            label="An AI uses this key"
            hint="Risky changes then wait until you approve them. This stays as it is for this key."
          />
        </div>
        <PermissionPicker
          value={permissions}
          onChange={setPermissions}
          place={{ team_id, project_id }}
          error={create.error}
        />
        <Problem
          error={create.error}
          fields={['name', 'team_id', 'project_id', 'expires_at', 'permissions']}
        />
        <div className="flex gap-2">
          <Button type="submit" disabled={create.isPending}>
            Create key
          </Button>
          <Button look="plain" onClick={props.close}>
            Cancel
          </Button>
        </div>
      </form>
    </Panel>
  )
}

function Keys({ keys, own = false }: { keys: ApiKey[]; own?: boolean }) {
  return (
    <List>
      {keys.map((key) => (
        <li key={key.id} className="px-4 py-3">
          <Row apiKey={key} own={own} />
        </li>
      ))}
    </List>
  )
}

function Row({ apiKey, own }: { apiKey: ApiKey; own: boolean }) {
  const { id, name, team_id, project_id, user_id, expires_at, last_used_at } = apiKey
  const [open, setOpen] = useState<'change' | 'delete'>()
  const [now] = useState(() => Date.now())
  const refresh = useRefresh()
  const teams = useTeamNames()
  const people = usePeople()
  const projects = useProjects()
  const can = useCan()
  const params = { path: { id } }
  const change = api.useMutation('patch', '/api-keys/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`The key ${name} was changed.`, answer)
      await refresh()
      setOpen(undefined)
    },
  })
  // A deleted key never works again, so there is no offer to take it back.
  const remove = api.useMutation('delete', '/api-keys/{id}', {
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  const close = () => {
    change.reset()
    remove.reset()
    setOpen(undefined)
  }
  if (open === 'change') {
    return (
      <EditKey
        apiKey={apiKey}
        pending={change.isPending}
        error={change.error}
        send={(body) => change.mutate({ params, body })}
        close={close}
      />
    )
  }
  const owner = people.data?.find((person) => person.user_id === user_id)
  const over = isOver(expires_at, now)
  const facts = [
    !own && `Belongs to ${owner?.name ?? user_id}`,
    teams.size > 1 && `Team ${teams.get(team_id) ?? team_id}`,
    project_id &&
      `Only ${projects.data?.find((project) => project.id === project_id)?.name ?? project_id}`,
    !over && (expires_at ? `Works until ${day(expires_at)}` : 'Works until it is deleted'),
    last_used_at ? `Last used ${day(last_used_at)}` : 'Never used',
  ]
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="min-w-0 flex-1 basis-60">
        <h3 className="font-medium break-words">
          {name}
          {apiKey.for_ai && <span className="font-normal text-muted"> (for an AI)</span>}
          {over && <span className="font-normal text-failed"> Expired</span>}
        </h3>
        <p className="break-words text-muted">{facts.filter(Boolean).join('. ')}.</p>
        <p className="break-words text-muted">
          {apiKey.permissions.map(inWords).join(', ') || 'It can do nothing'}.
        </p>
      </div>
      {own && (
        <Button look="plain" aria-label={`Change ${name}`} onClick={() => setOpen('change')}>
          Change
        </Button>
      )}
      {(own || can('api_keys.delete', { team_id, project_id })) && (
        <Button look="plain" aria-label={`Delete ${name}`} onClick={() => setOpen('delete')}>
          Delete
        </Button>
      )}
      {open === 'delete' && (
        <Confirm
          title={`Delete the key ${name} for good?`}
          action="Delete key"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          {!own && <p className="break-words">It belongs to {owner?.name ?? user_id}.</p>}
          <p>Whatever uses it stops working at once. A deleted key never comes back.</p>
        </Confirm>
      )}
    </div>
  )
}

function EditKey(props: {
  apiKey: ApiKey
  pending: boolean
  error: unknown
  send: (body: { name: string; permissions: string[] }) => void
  close: () => void
}) {
  const { apiKey, error } = props
  const [permissions, setPermissions] = useState(apiKey.permissions)
  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const name = String(new FormData(event.currentTarget).get('name'))
        props.send({ name, permissions })
      }}
    >
      <div className="max-w-sm">
        <Field
          ref={focus}
          label="Name"
          name="name"
          required
          defaultValue={apiKey.name}
          error={error}
        />
      </div>
      <PermissionPicker
        value={permissions}
        onChange={setPermissions}
        place={apiKey}
        error={error}
      />
      <Problem error={error} fields={['name', 'permissions']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={props.pending}>
          Save key
        </Button>
        <Button look="plain" onClick={props.close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
