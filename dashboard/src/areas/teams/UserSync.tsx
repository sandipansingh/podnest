import { useQuery } from '@tanstack/react-query'
import { KeyRound, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { ScimGroup, ScimToken, Team } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Table } from '../../ui/Table'
import { closeUndo } from '../../ui/undo'
import { readAll, useRefresh } from '../projects/data'
import { rolesForGroups } from './connection'
import { useRoles } from './data'
import { Copy, Face, Filter, IconButton, Named, OnlyOnce, Section, When } from './parts'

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
        about="Your provider adds and removes the people of this team by itself. It never changes an Owner."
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
        <Problem error={create.error} />
        <Panel>
          <Copy
            label="Address for your provider"
            text={`${window.location.origin}/api/v1/scim/v2`}
          />
        </Panel>
        <Load query={tokens}>
          {(items) => (
            <Table
              label="Tokens"
              rows={items.filter((token) => token.team_id === team.id)}
              id={(token) => token.id}
              empty="There is no token, so nothing is synced."
              columns={[
                {
                  title: 'Token',
                  cell: (token) => (
                    <Named icon={<Face icon={KeyRound} />}>
                      <span className="font-mono font-normal">{token.id}</span>
                    </Named>
                  ),
                },
                {
                  title: 'Last used',
                  cell: ({ last_used_at }) => (
                    <span className="text-muted">
                      {last_used_at ? <When at={last_used_at} /> : 'Never'}
                    </span>
                  ),
                },
              ]}
              actions={(token) => <DeleteToken token={token} />}
            />
          )}
        </Load>
      </Section>
      <Groups team={team} />
    </>
  )
}

function DeleteToken({ token }: { token: ScimToken }) {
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
    <>
      {can('sso.update', { team_id: token.team_id }) && (
        <IconButton
          look="danger-soft"
          icon={Trash2}
          label={`Delete the token ${token.id}`}
          onClick={() => setAsking(true)}
        />
      )}
      {asking && (
        <Confirm
          look="danger"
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
    </>
  )
}

function Groups({ team }: { team: Team }) {
  const groups = useGroups()
  return (
    <Section
      title="Groups of your company"
      about="Pick a role for each group. In several groups, Admin counts first, then the team’s own roles. Without a role from a group, people are Members."
    >
      <Load query={groups}>
        {(items) => (
          <Table
            label="Groups of your company"
            rows={items.filter((group) => group.team_id === team.id)}
            id={(group) => group.id}
            empty="Your provider has not sent any groups."
            columns={[
              { title: 'Group', cell: (group) => group.name },
              { title: 'Role', cell: (group) => <GroupRole group={group} team={team} /> },
              { title: 'People', right: true, wideOnly: true, cell: (group) => group.people },
            ]}
          />
        )}
      </Load>
    </Section>
  )
}

function GroupRole({ group, team }: { group: ScimGroup; team: Team }) {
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
    <>
      {can('sso.update', { team_id: team.id }) ? (
        <Filter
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
        </Filter>
      ) : (
        nameOf(group.role_id)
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
    </>
  )
}
