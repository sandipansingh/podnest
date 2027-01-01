import { useMutation, useQuery } from '@tanstack/react-query'
import {
  Bot,
  CircleCheck,
  Eye,
  KeyRound,
  Lock,
  type LucideIcon,
  Pencil,
  Trash2,
} from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { ApiKey } from '../../api/schema'
import { Button, Field, Load, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { Table, Tools } from '../../ui/Table'
import { AskAgain, useAgain } from '../account/again'
import { readAll, useProjects, useRefresh } from '../projects/data'
import { PermissionPicker } from '../teams/PermissionPicker'
import { Face, Filter, FormWindow, IconButton, Named, OnlyOnce, Rights, When } from '../teams/parts'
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
      about="For the command line, scripts and AI tools. A key can never do more than the person or team it belongs to."
      actions={<Button onClick={() => setAdding(true)}>New key</Button>}
    >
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
      {adding && me.data && (
        <AskAgain me={me.data} why="a key of the team works without you">
          <NewKey
            done={(key) => {
              setMade(key)
              setAdding(false)
            }}
            close={() => setAdding(false)}
          />
        </AskAgain>
      )}
      <Load query={me}>
        {({ id }) => <Load query={keys}>{(items) => <Keys keys={items} me={id} />}</Load>}
      </Load>
    </Screen>
  )
}

/** Names for what a key belongs to. */
function useNames() {
  const teams = useTeamNames()
  const people = usePeople()
  const projects = useProjects()
  return {
    ownerOf: ({ user_id }: ApiKey) =>
      !user_id
        ? 'The team'
        : (people.data?.find((person) => person.user_id === user_id)?.name ?? user_id),
    whereOf({ team_id, project_id }: ApiKey) {
      const team = teams.get(team_id) ?? team_id
      if (!project_id) return teams.size > 1 ? `All projects of ${team}` : 'All projects'
      const project = projects.data?.find((one) => one.id === project_id)?.name ?? project_id
      return teams.size > 1 ? `${project} (${team})` : project
    },
  }
}

/** In one word. The button in the row shows all of it. */
function accessOf({ permissions }: ApiKey): [LucideIcon, string] {
  if (permissions.includes('*')) return [CircleCheck, 'Full access']
  if (permissions.every((one) => one.endsWith('.read'))) return [Eye, 'Read only']
  return [Lock, 'Restricted']
}

function Keys({ keys, me }: { keys: ApiKey[]; me: string }) {
  const [now] = useState(() => Date.now())
  const [text, find] = useState('')
  const [whose, setWhose] = useState('')
  const names = useNames()
  const others = keys.some((key) => key.user_id !== me)
  const shown = keys.filter(
    (key) =>
      `${key.name} ${names.ownerOf(key)}`.toLowerCase().includes(text.toLowerCase()) &&
      (!whose || (key.user_id === me) === (whose === 'mine')),
  )
  return (
    <>
      {keys.length > 0 && (
        <Tools label="Find a key" text={text} find={find}>
          {others && (
            <Filter label="Whose" value={whose} onChange={(event) => setWhose(event.target.value)}>
              <option value="">All keys</option>
              <option value="mine">Your keys</option>
              <option value="others">Keys of others</option>
            </Filter>
          )}
        </Tools>
      )}
      <Table
        label="API keys"
        rows={shown}
        id={(key) => key.id}
        empty={
          keys.length === 0
            ? 'You have no keys. Make one for the command line, a script or an AI tool.'
            : 'No key fits this search.'
        }
        columns={[
          {
            title: 'Name',
            cell: (key) => (
              <Named
                icon={<Face icon={key.for_ai ? Bot : KeyRound} />}
                about={key.for_ai ? 'For an AI' : undefined}
              >
                {key.name}
              </Named>
            ),
          },
          ...(others
            ? [
                {
                  title: 'Belongs to',
                  wideOnly: true,
                  cell: (key: ApiKey) => (key.user_id === me ? 'You' : names.ownerOf(key)),
                },
              ]
            : []),
          {
            title: 'What it may do',
            wideOnly: true,
            cell: (key) => {
              const [Icon, word] = accessOf(key)
              return (
                <span className="flex min-w-32 gap-3">
                  <Icon size={16} className="mt-0.5 shrink-0 text-muted" />
                  <span>
                    {word}
                    <span className="block text-muted">{names.whereOf(key)}</span>
                  </span>
                </span>
              )
            },
          },
          {
            title: 'Last used',
            wideOnly: true,
            cell: ({ last_used_at }) => (
              <span className="text-muted">
                {last_used_at ? <When at={last_used_at} /> : 'Never'}
              </span>
            ),
          },
          {
            title: 'Ends',
            wideOnly: true,
            cell: ({ expires_at }) => (
              <span className="text-muted">{expires_at ? <When at={expires_at} /> : 'Never'}</span>
            ),
          },
          {
            title: 'Status',
            cell: ({ expires_at }) =>
              isOver(expires_at, now) ? (
                <Status look="failed">Expired</Status>
              ) : (
                <Status look="live">Works</Status>
              ),
          },
        ]}
        actions={(key) => (
          <Actions apiKey={key} own={key.user_id === me} owner={names.ownerOf(key)} />
        )}
      />
    </>
  )
}

type NewBody = {
  team_id: string
  project_id: string | null
  name: string
  permissions: string[]
  expires_at: number | null
  for_ai: boolean
  /** It belongs to the team and not to this person. */
  of_team: boolean
}

function NewKey(props: {
  done: (key: { name: string; token: string }) => void
  close: () => void
}) {
  const teams = [...useTeamNames()]
  const projects = useProjects()
  const refresh = useRefresh()
  const can = useCan()
  const again = useAgain()
  const [team_id, setTeam] = useState(teams[0]?.[0] ?? '')
  const [project_id, setProject] = useState('')
  const [permissions, setPermissions] = useState<string[]>([])
  // `gcTime` forgets the token when this form is closed.
  const create = useMutation({
    gcTime: 0,
    mutationFn: async ({ of_team, ...body }: NewBody) => {
      const made = of_team
        ? await again(() => client.POST('/api-keys/for-team', { body }))
        : await client.POST('/api-keys', { body })
      return made.data!
    },
    onSuccess: async (answer, { name }) => {
      if ('token' in answer) props.done({ name, token: String(answer.token) })
      await refresh()
    },
  })
  return (
    <FormWindow
      title="New API key"
      action="Create key"
      wide
      pending={create.isPending}
      error={create.error}
      fields={['name', 'team_id', 'project_id', 'expires_at', 'permissions']}
      close={props.close}
      send={(form) =>
        create.mutate({
          team_id,
          project_id: project_id || null,
          name: String(form.get('name')),
          permissions,
          expires_at: expiryOf(String(form.get('expires_at')), Date.now()),
          for_ai: form.has('for_ai'),
          of_team: form.has('of_team'),
        })
      }
    >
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
      {can('*', { team_id }) && (
        <Check
          name="of_team"
          label="The key belongs to the team"
          hint="For programs such as Terraform. It goes on working when you leave the team. Delete it if somebody who left may know it."
        />
      )}
      <PermissionPicker
        value={permissions}
        onChange={setPermissions}
        place={{ team_id, project_id }}
        error={create.error}
      />
    </FormWindow>
  )
}

function Actions({ apiKey, own, owner }: { apiKey: ApiKey; own: boolean; owner: string }) {
  const { id, name, team_id, project_id } = apiKey
  const [open, setOpen] = useState<'see' | 'change' | 'delete'>()
  const refresh = useRefresh()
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
  return (
    <>
      <IconButton icon={Eye} label={`Show what ${name} may do`} onClick={() => setOpen('see')} />
      {own && (
        <IconButton icon={Pencil} label={`Change ${name}`} onClick={() => setOpen('change')} />
      )}
      {(own || can('api_keys.delete', { team_id, project_id })) && (
        <IconButton
          look="danger-soft"
          icon={Trash2}
          label={`Delete ${name}`}
          onClick={() => setOpen('delete')}
        />
      )}
      {open === 'see' && (
        <Rights
          title={`What the key ${name} may do`}
          permissions={apiKey.permissions}
          close={close}
        />
      )}
      {open === 'change' && (
        <EditKey
          apiKey={apiKey}
          pending={change.isPending}
          error={change.error}
          send={(body) => change.mutate({ params, body })}
          close={close}
        />
      )}
      {open === 'delete' && (
        <Confirm
          look="danger"
          title={`Delete the key ${name} for good?`}
          action="Delete key"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          {!own && (
            <p className="wrap-anywhere">It belongs to {apiKey.user_id ? owner : 'the team'}.</p>
          )}
          <p>Whatever uses it stops working at once. A deleted key never comes back.</p>
        </Confirm>
      )}
    </>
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
    <FormWindow
      title={`Change the key ${apiKey.name}`}
      action="Save key"
      wide
      pending={props.pending}
      error={error}
      fields={['name', 'permissions']}
      send={(form) => props.send({ name: String(form.get('name')), permissions })}
      close={props.close}
    >
      <Field
        ref={focus}
        label="Name"
        name="name"
        required
        defaultValue={apiKey.name}
        error={error}
      />
      <PermissionPicker
        value={permissions}
        onChange={setPermissions}
        place={apiKey}
        error={error}
      />
    </FormWindow>
  )
}
