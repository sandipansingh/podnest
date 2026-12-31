import { useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { ScimGroup, ScimToken, Team } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { closeUndo } from '../../ui/undo'
import { readAll, useRefresh } from '../projects/data'
import { rolesForGroups } from './connection'
import { useRoles } from './data'
import { Copy, List, OnlyOnce, Section, time } from './parts'

const useTokens = () =>
  useQuery({
    queryKey: ['get', '/scim-tokens', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit: 100, after }
        return (await client.GET('/scim-tokens', { params: { query } })).data!
      }),
  })

const useGroups = () =>
  useQuery({
    queryKey: ['get', '/scim-groups', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit: 100, after }
        return (await client.GET('/scim-groups', { params: { query } })).data!
      }),
  })

/** SCIM: the company's provider adds and removes people by itself. */
export default function UserSync({ team }: { team: Team }) {
  const tokens = useTokens()
  const refresh = useRefresh()
  const can = useCan()
  const [secret, setSecret] = useState<string>()
  // `gcTime` forgets the token when this page is closed.
  const create = api.useMutation('post', '/scim-tokens', {
    gcTime: 0,
    onSuccess: async (answer) => {
      if ('token' in answer) setSecret(String(answer.token))
      create.reset()
      await refresh()
    },
  })
  return (
    <>
      {secret && (
        <OnlyOnce
          title="The new token"
          label="SCIM token"
          secret={secret}
          close={() => setSecret(undefined)}
        >
          <p>
            Give it to your provider now. It is not shown again. Keep it as safe as an Owner’s
            password: it has power over everyone in this team.
          </p>
        </OnlyOnce>
      )}
      <Section
        title="User sync (SCIM)"
        actions={
          can('*', { team_id: team.id }) && (
            <Button
              look="plain"
              disabled={create.isPending}
              onClick={() => create.mutate({ body: { team_id: team.id } })}
            >
              New token
            </Button>
          )
        }
      >
        <p className="text-muted">
          Your provider adds and removes the people of this team by itself. It never changes an
          Owner.
        </p>
        <Problem error={create.error} />
        <div className="max-w-xl">
          <Copy
            label="Address for your provider"
            text={`${window.location.origin}/api/v1/scim/v2`}
          />
        </div>
        <Load query={tokens}>
          {(items) => {
            const here = items.filter((token) => token.team_id === team.id)
            if (here.length === 0) return <Empty>There is no token, so nothing is synced.</Empty>
            return (
              <List>
                {here.map((token) => (
                  <li key={token.id} className="px-4 py-3">
                    <Token token={token} />
                  </li>
                ))}
              </List>
            )
          }}
        </Load>
      </Section>
      <Groups team={team} />
    </>
  )
}

function Token({ token }: { token: ScimToken }) {
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const can = useCan()
  const remove = api.useMutation('delete', '/scim-tokens/{id}', {
    onSuccess: async () => {
      // It cannot be taken back, and neither can an earlier change of it.
      closeUndo()
      await refresh()
    },
  })
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="min-w-0 flex-1 basis-60">
        <p className="font-mono break-all">{token.id}</p>
        <p className="text-muted">
          {token.last_used_at ? `Last used ${time(token.last_used_at)}` : 'Never used'}
        </p>
      </div>
      {can('sso.update', { team_id: token.team_id }) && (
        <Button
          look="plain"
          aria-label={`Delete the token ${token.id}`}
          onClick={() => setAsking(true)}
        >
          Delete
        </Button>
      )}
      {asking && (
        <Confirm
          title="Delete this SCIM token for good?"
          action="Delete token"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: token.id } } })}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p className="font-mono break-all">{token.id}</p>
          <p>
            Your provider can no longer add or remove people with it. Those it sent stay in the
            team.
          </p>
        </Confirm>
      )}
    </div>
  )
}

function Groups({ team }: { team: Team }) {
  const groups = useGroups()
  return (
    <Section title="Groups of your company">
      <p className="text-muted">
        Pick a role for each group. In several groups, Admin counts first, then the team’s own
        roles. Without a role from a group, people are Members.
      </p>
      <Load query={groups}>
        {(items) => {
          const here = items.filter((group) => group.team_id === team.id)
          if (here.length === 0) return <Empty>Your provider has not sent any groups.</Empty>
          return (
            <List>
              {here.map((group) => (
                <li key={group.id} className="px-4 py-3">
                  <Group group={group} team={team} />
                </li>
              ))}
            </List>
          )
        }}
      </Load>
    </Section>
  )
}

function Group({ group, team }: { group: ScimGroup; team: Team }) {
  // Chosen, but not saved: it changes at once what all these people may do.
  const [chosen, setChosen] = useState<string>()
  const refresh = useRefresh()
  const can = useCan()
  const roles = useRoles(team.id)
  const mine = api.useQuery('get', '/me').data?.teams ?? []
  const save = api.useMutation('patch', '/scim-groups/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`The role of the group ${group.name} was changed.`, answer)
      await refresh()
      setChosen(undefined)
    },
  })
  const offered = rolesForGroups(roles.data ?? [], mine, team.id)
  const nameOf = (id: string | null | undefined) =>
    id ? (roles.data?.find((role) => role.id === id)?.name ?? id) : 'No role'
  const people = `${group.people} ${group.people === 1 ? 'person' : 'people'}`
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
      <div className="min-w-0 flex-1 basis-60">
        <h3 className="font-medium break-words">{group.name}</h3>
        <p className="text-muted">{people}</p>
      </div>
      {can('sso.update', { team_id: team.id }) ? (
        <Select
          label={`Role of ${group.name}`}
          value={group.role_id ?? ''}
          onChange={(event) => setChosen(event.target.value)}
        >
          <option value="">No role</option>
          {group.role_id && !offered.some((role) => role.id === group.role_id) && (
            <option value={group.role_id}>{nameOf(group.role_id)}</option>
          )}
          {offered.map((role) => (
            <option key={role.id} value={role.id}>
              {role.name}
            </option>
          ))}
        </Select>
      ) : (
        <p>{nameOf(group.role_id)}</p>
      )}
      {chosen !== undefined && (
        <Confirm
          title={`Change the role of the group ${group.name}?`}
          action="Change role"
          pending={save.isPending}
          error={save.error}
          onConfirm={() =>
            save.mutate({ params: { path: { id: group.id } }, body: { role_id: chosen || null } })
          }
          close={() => {
            save.reset()
            setChosen(undefined)
          }}
        >
          <p>
            From “{nameOf(group.role_id)}” to “{nameOf(chosen)}”, at once for {people}.
          </p>
        </Confirm>
      )}
    </div>
  )
}
