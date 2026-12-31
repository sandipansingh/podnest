import { useNavigate } from '@tanstack/react-router'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Invite, Member, Role, Team } from '../../api/schema'
import { Button, Empty, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { closeUndo } from '../../ui/undo'
import { useProjects, useRefresh } from '../projects/data'
import { useAllEnvironments, useInvites, useMembers, useRoles } from './data'
import { GrantFields, readGrant } from './Grant'
import { List, OnlyOnce, Section, time } from './parts'
import { byPerson, type Person } from './people'
import { mayGive } from './permissions'

export default function Members({ team }: { team: Team }) {
  const members = useMembers(team.id)
  return (
    <>
      <Section title="People">
        <Load query={members}>
          {(items) => (
            <List>
              {byPerson(items).map((person) => (
                <li key={person.user_id} className="flex flex-col gap-3 px-4 py-3">
                  <PersonRow person={person} team={team} />
                </li>
              ))}
            </List>
          )}
        </Load>
      </Section>
      <Invites team={team} />
    </>
  )
}

/** Names for the role and the place of a member or an invite. */
function useNames(team_id: string) {
  const roles = useRoles(team_id)
  const projects = useProjects()
  const environments = useAllEnvironments()
  const role = (id: string): Role | undefined => roles.data?.find((one) => one.id === id)
  return {
    role,
    inWords(given: Pick<Member, 'role_id' | 'project_id' | 'environment_id'>) {
      const { role_id, project_id, environment_id } = given
      const name = role(role_id)?.name ?? 'Unknown role'
      if (!project_id) return `${name} in the whole team`
      // Someone may see a member without seeing the project, or it is in the bin.
      const project = projects.data?.find((one) => one.id === project_id)?.name ?? project_id
      if (!environment_id) return `${name} in ${project}`
      const environment = environments.data?.find((one) => one.id === environment_id)?.name
      return `${name} in ${project}, only ${environment ?? environment_id}`
    },
  }
}

function PersonRow({ person, team }: { person: Person; team: Team }) {
  const [adding, setAdding] = useState(false)
  const refresh = useRefresh()
  const can = useCan()
  const me = api.useQuery('get', '/me')
  const add = api.useMutation('post', '/members', {
    onSuccess: async (answer) => {
      offerUndo(`${person.name} got another role.`, answer)
      await refresh()
      setAdding(false)
    },
  })
  // Someone with a role in one project may give another one there, so this asks in each place.
  const mayAdd = (me.data?.teams ?? []).some(
    (role) =>
      role.id === team.id &&
      can('members.create', {
        team_id: team.id,
        project_id: role.project_id,
        environment_id: role.environment_id,
      }),
  )
  return (
    <>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <div className="mr-auto min-w-0">
          <h3 className="font-medium break-words">
            {person.name}
            {person.user_id === me.data?.id && <span className="text-muted"> (you)</span>}
          </h3>
          <p className="break-words text-muted">{person.email}</p>
        </div>
        {mayAdd && !adding && (
          <Button
            look="plain"
            aria-label={`Give ${person.name} another role`}
            onClick={() => setAdding(true)}
          >
            Add role
          </Button>
        )}
      </div>
      <ul className="flex flex-col gap-2" aria-label={`Roles of ${person.name}`}>
        {person.roles.map((member) => (
          <li key={member.id}>
            <RoleRow member={member} last={person.roles.length === 1} />
          </li>
        ))}
      </ul>
      {adding && (
        <GrantForm
          team_id={team.id}
          permission="members.create"
          action="Add role"
          pending={add.isPending}
          error={add.error}
          send={(form) =>
            add.mutate({
              body: { team_id: team.id, user_id: person.user_id, ...readGrant(form) },
            })
          }
          close={() => {
            add.reset()
            setAdding(false)
          }}
        />
      )}
    </>
  )
}

function RoleRow({ member, last }: { member: Member; last: boolean }) {
  const [open, setOpen] = useState<'change' | 'remove'>()
  const navigate = useNavigate()
  const refresh = useRefresh()
  const names = useNames(member.team_id)
  const can = useCan()
  const me = api.useQuery('get', '/me')
  const { id, team_id, project_id, environment_id, name } = member
  const myself = member.user_id === me.data?.id
  const params = { path: { id } }

  const change = api.useMutation('patch', '/members/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`The role of ${name} was changed.`, answer)
      await refresh()
      setOpen(undefined)
    },
  })
  const remove = api.useMutation('delete', '/members/{id}', {
    onSuccess: async (answer) => {
      if (myself && last) {
        // Nobody can undo leaving by themselves, and this page is gone for them.
        closeUndo()
        await navigate({ to: '/teams' })
      } else {
        offerUndo(last ? `${name} left the team.` : `${name} lost a role.`, answer)
      }
      await refresh()
    },
  })
  const close = () => {
    change.reset()
    remove.reset()
    setOpen(undefined)
  }

  const place = { team_id, project_id, environment_id }
  const role = names.role(member.role_id)
  // Nobody changes someone who has more rights than they have themselves.
  const above = !role || !mayGive(me.data?.teams ?? [], role.permissions, place)
  const text = names.inWords(member)

  if (open === 'change') {
    return (
      <GrantForm
        team_id={team_id}
        permission="members.update"
        given={member}
        action="Save role"
        pending={change.isPending}
        error={change.error}
        send={(form) => change.mutate({ params, body: readGrant(form) })}
        close={close}
      />
    )
  }
  return (
    <div className="flex flex-wrap items-center gap-2">
      <span className="mr-auto min-w-0 break-words">{text}</span>
      {!above && can('members.update', place) && (
        <Button
          look="plain"
          aria-label={`Change ${name}: ${text}`}
          onClick={() => setOpen('change')}
        >
          Change
        </Button>
      )}
      {!above && can('members.delete', place) && (
        <Button
          look="plain"
          aria-label={`Remove ${name}: ${text}`}
          onClick={() => setOpen('remove')}
        >
          Remove
        </Button>
      )}
      {open === 'remove' && (
        <Confirm
          title={last ? `Remove ${name} from the team?` : `Take this role away from ${name}?`}
          action={last ? 'Remove from team' : 'Take role away'}
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p className="break-words">
            {member.email}: {text}.
          </p>
          {last && (
            <p>
              {myself ? 'You lose' : 'They lose'} all access to this team, and{' '}
              {myself ? 'your' : 'their'} API keys for it are deleted for good. Invites that{' '}
              {myself ? 'you' : 'they'} sent still work, so check the open ones below.
            </p>
          )}
        </Confirm>
      )}
    </div>
  )
}

type GrantFormProps = {
  team_id: string
  permission: string
  given?: Member
  action: string
  pending: boolean
  error: unknown
  send: (form: FormData) => void
  close: () => void
  children?: ReactNode
}

function GrantForm(props: GrantFormProps) {
  const { team_id, permission, given, error } = props
  return (
    <form
      className="flex max-w-md flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        props.send(new FormData(event.currentTarget))
      }}
    >
      {props.children}
      <GrantFields team_id={team_id} permission={permission} given={given} error={error} />
      <Problem error={error} fields={['email', 'project_id', 'environment_id', 'role_id']} />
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

function Invites({ team }: { team: Team }) {
  const invites = useInvites(team.id)
  const refresh = useRefresh()
  const names = useNames(team.id)
  const can = useCan()
  const me = api.useQuery('get', '/me')
  const [adding, setAdding] = useState(false)
  const [made, setMade] = useState<{ email: string; url: string }>()
  const create = api.useMutation('post', '/invites', {
    onSuccess: async (answer, sent) => {
      if ('url' in answer) {
        // Without a domain, as on a developer's machine, the answer is only the path.
        const url = new URL(answer.url, window.location.origin).href
        setMade({ email: sent.body.email, url })
      }
      // The link must not stay in memory once it is closed.
      create.reset()
      setAdding(false)
      await refresh()
    },
  })
  const mayInvite = (me.data?.teams ?? []).some(
    (role) =>
      role.id === team.id &&
      can('invites.create', {
        team_id: team.id,
        project_id: role.project_id,
        environment_id: role.environment_id,
      }),
  )
  return (
    <>
      {made && (
        <OnlyOnce
          title="Send this link"
          label="Invite link"
          secret={made.url}
          close={() => setMade(undefined)}
        >
          <p className="break-words">
            Send it to {made.email}. It works once, for 7 days. It is shown only now, and Podnest
            sends no email by itself.
          </p>
        </OnlyOnce>
      )}
      <Section
        title="Open invites"
        actions={
          mayInvite &&
          !adding && (
            <Button look="plain" onClick={() => setAdding(true)}>
              Invite someone
            </Button>
          )
        }
      >
        {adding && (
          <GrantForm
            team_id={team.id}
            permission="invites.create"
            action="Make invite link"
            pending={create.isPending}
            error={create.error}
            send={(form) =>
              create.mutate({
                body: {
                  team_id: team.id,
                  email: String(form.get('email')),
                  ...readGrant(form),
                },
              })
            }
            close={() => {
              create.reset()
              setAdding(false)
            }}
          >
            <Field
              ref={focus}
              label="Email"
              name="email"
              type="email"
              autoComplete="off"
              required
              error={create.error}
            />
          </GrantForm>
        )}
        <Load query={invites}>
          {(items) =>
            items.length === 0 ? (
              <Empty>No invite is open.</Empty>
            ) : (
              <List>
                {items.map((invite) => (
                  <li key={invite.id} className="px-4 py-3">
                    <InviteRow invite={invite} text={names.inWords(invite)} />
                  </li>
                ))}
              </List>
            )
          }
        </Load>
      </Section>
    </>
  )
}

function InviteRow({ invite, text }: { invite: Invite; text: string }) {
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const can = useCan()
  // It cannot be undone, so there is no offer to.
  const remove = api.useMutation('delete', '/invites/{id}', {
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
      <div className="mr-auto min-w-0">
        <p className="break-words">{invite.email}</p>
        <p className="break-words text-muted">
          {text}. Works until {time(invite.expires_at)}.
        </p>
      </div>
      {can('invites.delete', invite) && (
        <Button
          look="plain"
          aria-label={`Take back the invite for ${invite.email}`}
          onClick={() => setAsking(true)}
        >
          Take back
        </Button>
      )}
      {asking && (
        <Confirm
          title={`Take back the invite for ${invite.email}?`}
          action="Take back invite"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: invite.id } } })}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p>Its link stops working for good. You can make a new one.</p>
        </Confirm>
      )}
    </div>
  )
}
