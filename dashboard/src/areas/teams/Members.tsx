import { useQuery } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { Link2, Mail, Pencil, Trash2, UserPlus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { Invite, Member, Role, Team } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { today } from '../../ui/calendar'
import { Confirm, offerUndo } from '../../ui/changes'
import { DayField } from '../../ui/DayField'
import { Check, focus } from '../../ui/fields'
import { useNow } from '../../ui/now'
import { Table, Tools } from '../../ui/Table'
import { BarActions } from '../../ui/Trail'
import { closeUndo } from '../../ui/undo'
import { readAll, useProjects, useRefresh } from '../projects/data'
import { useAllEnvironments, useInvites, useMembers, useRoles } from './data'
import { endInWords, endOf, lastDay } from './ends'
import { GrantFields, readGrant } from './Grant'
import { Help } from './Help'
import { Face, Filter, FormWindow, IconButton, Named, OnlyOnce, Section, When } from './parts'
import { byPerson, type Person } from './people'
import { mayGive } from './permissions'

const WHOLE_TEAM = 'The whole team'
const FIELDS = ['email', 'project_id', 'environment_id', 'role_id']

/** One role of a person. Those with several have a row for each. */
type Line = { member: Member; person: Person; first: boolean }

export default function Members({ team }: { team: Team }) {
  const members = useMembers(team.id)
  const names = useNames(team.id)
  const me = api.useQuery('get', '/me')
  const [text, find] = useState('')
  const [role, setRole] = useState('')

  const lines = (all: Member[]): Line[] =>
    byPerson(all).flatMap((person) =>
      person.roles
        .filter(
          ({ name, email, role_id }) =>
            `${name} ${email}`.toLowerCase().includes(text.toLowerCase()) &&
            (!role || role_id === role),
        )
        .map((member, at) => ({ member, person, first: at === 0 })),
    )
  return (
    <>
      <NewInvite team={team} />
      <Section title="People">
        <Tools label="Find a person" text={text} find={find}>
          <Filter label="Role" value={role} onChange={(event) => setRole(event.target.value)}>
            <option value="">All roles</option>
            {names.roles.map(({ id, name }) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Filter>
        </Tools>
        <Load query={members}>
          {(items) => (
            <Table
              label="People"
              rows={lines(items)}
              id={({ member }) => member.id}
              empty="Nobody fits this search."
              columns={[
                {
                  title: 'Person',
                  cell: ({ person }) => (
                    <Named icon={<Face name={person.name} />} about={person.email}>
                      {person.name}
                      {person.user_id === me.data?.id && (
                        <span className="font-normal text-muted"> (you)</span>
                      )}
                    </Named>
                  ),
                },
                {
                  title: 'Role',
                  cell: ({ member }) => (
                    <RoleCell {...names.said(member)} ends_at={member.ends_at} />
                  ),
                },
                {
                  title: 'Where',
                  wideOnly: true,
                  cell: ({ member }) => <span className="text-muted">{names.whereOf(member)}</span>,
                },
              ]}
              actions={(line) => <RoleActions {...line} team={team} />}
            />
          )}
        </Load>
      </Section>
      <OpenInvites team={team} />
    </>
  )
}

/** On a phone a narrower place stands below the role, as there is no room for its column. */
function RoleCell(props: { role: string; where: string; ends_at?: number | null }) {
  const { role, where, ends_at } = props
  const now = useNow()
  return (
    <>
      {role}
      {where !== WHOLE_TEAM && <span className="block text-muted md:hidden">{where}</span>}
      {ends_at && <span className="block text-muted">{endInWords(ends_at, now)}</span>}
    </>
  )
}

/** For a freelancer, or a helper for some days. Read it with `readEnd`. */
function LastDay({ given }: { given?: number | null }) {
  const [day, choose] = useState(() => lastDay(given))
  return (
    <div className="flex flex-col gap-2">
      <span className="font-medium">Last day</span>
      <DayField label="Last day" value={day} min={today()} choose={choose} empty="No end" />
      <input type="hidden" name="ends_at" value={day} />
      <p className="text-muted">After this day the access ends by itself.</p>
    </div>
  )
}

const readEnd = (form: FormData, before?: number | null) =>
  endOf(String(form.get('ends_at') ?? ''), before)

type Given = Pick<Member, 'role_id' | 'project_id' | 'environment_id'>

/** Names for the role and the place of a member or an invite. */
function useNames(team_id: string) {
  const roles = useRoles(team_id)
  const projects = useProjects()
  const environments = useAllEnvironments()
  const role = (id: string): Role | undefined => roles.data?.find((one) => one.id === id)
  const roleOf = ({ role_id }: Given) => role(role_id)?.name ?? 'Unknown role'
  const whereOf = ({ project_id, environment_id }: Given) => {
    if (!project_id) return WHOLE_TEAM
    // Someone may see a member without seeing the project, or it is in the bin.
    const project = projects.data?.find((one) => one.id === project_id)?.name ?? project_id
    if (!environment_id) return project
    const environment = environments.data?.find((one) => one.id === environment_id)?.name
    return `${project}, only ${environment ?? environment_id}`
  }
  return {
    role,
    roles: roles.data ?? [],
    whereOf,
    said: (given: Given) => ({ role: roleOf(given), where: whereOf(given) }),
    inWords: (given: Given) =>
      `${roleOf(given)} in ${given.project_id ? whereOf(given) : 'the whole team'}`,
  }
}

/** Someone with a role in one project may do it there only, so this asks in each of their places. */
function useMaySomewhere(team: Team) {
  const can = useCan()
  const mine = api.useQuery('get', '/me').data?.teams ?? []
  return (permission: string) =>
    mine.some(
      ({ id, project_id, environment_id }) =>
        id === team.id && can(permission, { team_id: team.id, project_id, environment_id }),
    )
}

function RoleActions({ member, person, first, team }: Line & { team: Team }) {
  const [open, setOpen] = useState<'add' | 'change' | 'remove'>()
  const navigate = useNavigate()
  const refresh = useRefresh()
  const names = useNames(member.team_id)
  const can = useCan()
  const maySomewhere = useMaySomewhere(team)
  const me = api.useQuery('get', '/me')
  const { id, team_id, project_id, environment_id, name } = member
  const myself = member.user_id === me.data?.id
  const last = person.roles.length === 1
  const params = { path: { id } }

  const add = api.useMutation('post', '/members', {
    onSuccess: async (answer) => {
      offerUndo(`${name} got another role.`, answer)
      await refresh()
      setOpen(undefined)
    },
  })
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
    add.reset()
    change.reset()
    remove.reset()
    setOpen(undefined)
  }

  const place = { team_id, project_id, environment_id }
  const role = names.role(member.role_id)
  // Nobody changes someone who has more rights than they have themselves.
  const above = !role || !mayGive(me.data?.teams ?? [], role.permissions, place)
  const text = names.inWords(member)
  const owns = person.roles.some(({ role_id }) => names.role(role_id)?.permissions.includes('*'))

  return (
    <>
      {first && maySomewhere('members.create') && (
        <IconButton
          icon={UserPlus}
          label={`Give ${name} another role`}
          onClick={() => setOpen('add')}
        />
      )}
      {!above && can('members.update', place) && (
        <IconButton
          icon={Pencil}
          label={`Change ${name}: ${text}`}
          onClick={() => setOpen('change')}
        />
      )}
      {!above && can('members.delete', place) && (
        <IconButton
          look="danger-soft"
          icon={Trash2}
          label={`Remove ${name}: ${text}`}
          onClick={() => setOpen('remove')}
        />
      )}
      {first && !myself && !owns && can('*') && can('*', { team_id }) && <Help person={person} />}
      {open === 'add' && (
        <FormWindow
          title={`Give ${name} another role`}
          action="Add role"
          pending={add.isPending}
          error={add.error}
          fields={FIELDS}
          send={(form) =>
            add.mutate({
              body: {
                team_id,
                user_id: member.user_id,
                ...readGrant(form),
                ends_at: readEnd(form),
              },
            })
          }
          close={close}
        >
          <GrantFields team_id={team_id} permission="members.create" error={add.error} />
          <LastDay />
        </FormWindow>
      )}
      {open === 'change' && (
        <FormWindow
          title={`Change the role of ${name}`}
          action="Save role"
          pending={change.isPending}
          error={change.error}
          fields={FIELDS}
          send={(form) =>
            change.mutate({
              params,
              body: { ...readGrant(form), ends_at: readEnd(form, member.ends_at) },
            })
          }
          close={close}
        >
          <GrantFields
            team_id={team_id}
            permission="members.update"
            given={member}
            error={change.error}
          />
          <LastDay given={member.ends_at} />
        </FormWindow>
      )}
      {open === 'remove' && (
        <Confirm
          look="danger"
          title={last ? `Remove ${name} from the team?` : `Take this role away from ${name}?`}
          action={last ? 'Remove from team' : 'Take role away'}
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p className="wrap-anywhere">
            {member.email}: {text}.
          </p>
          {last && <KeysThatStop person={person} team_id={team_id} />}
          {last && (
            <p>
              {myself ? 'You lose' : 'They lose'} all access to this team, and{' '}
              {myself ? 'your' : 'their'} API keys for it are deleted for good. Invites that{' '}
              {myself ? 'you' : 'they'} sent still work, so check the open ones too.
            </p>
          )}
        </Confirm>
      )}
    </>
  )
}

/** Whatever uses these keys stops, such as a script that somebody forgot. */
function KeysThatStop({ person, team_id }: { person: Person; team_id: string }) {
  const keys = useQuery({
    queryKey: ['get', '/api-keys', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/api-keys', { params: { query: { limit: 100, after } } })
        return data!
      }),
  })
  const names = keys.data
    ?.filter((key) => key.user_id === person.user_id && key.team_id === team_id)
    .map((key) => key.name)
  if (!names?.length) return <Problem error={keys.error} />
  return (
    <p className="wrap-anywhere">
      These API keys stop working: <strong>{names.join(', ')}</strong>. If a program uses one, first
      give it a key that belongs to the team.
    </p>
  )
}

type Made = { email: string; url: string; sent: boolean }

/** Makes the link of an invite. */
function useCreateInvite(done: (made?: Made) => void) {
  const refresh = useRefresh()
  const create = api.useMutation('post', '/invites', {
    onSuccess: async (answer, { body }) => {
      // Without a domain, as on a developer's machine, the answer is only the path.
      done(
        'url' in answer
          ? {
              email: body.email,
              url: new URL(answer.url, window.location.origin).href,
              sent: body.send_email === true,
            }
          : undefined,
      )
      // The link must not stay in memory once it is closed.
      create.reset()
      await refresh()
    },
  })
  return create
}

/** Only if an Owner has switched on emails to people. */
function SendEmail() {
  const mail = api.useQuery('get', '/sign-in/forgot-password')
  if (!mail.data?.available) return null
  return <Check label="Also send the link by email" name="send_email" />
}

const wantsEmail = (form: FormData) => form.has('send_email')

function MadeLink({ made, close }: { made: Made; close: () => void }) {
  return (
    <OnlyOnce
      title={made.sent ? 'The link is on its way' : 'Send this link'}
      label="Invite link"
      secret={made.url}
      close={close}
    >
      <p className="wrap-anywhere">
        {made.sent
          ? `Podnest sends it to ${made.email} now. If no email arrives, send them the link yourself.`
          : `Send it to ${made.email}.`}{' '}
        It works once, for 7 days. It is shown only now.
      </p>
    </OnlyOnce>
  )
}

function NewInvite({ team }: { team: Team }) {
  const maySomewhere = useMaySomewhere(team)
  const [adding, setAdding] = useState(false)
  const [made, setMade] = useState<Made>()
  const create = useCreateInvite((link) => {
    setMade(link)
    setAdding(false)
  })
  return (
    <>
      {maySomewhere('invites.create') && (
        <BarActions>
          <Button onClick={() => setAdding(true)}>Invite someone</Button>
        </BarActions>
      )}
      {adding && (
        <FormWindow
          title={`Invite someone to ${team.name}`}
          action="Make invite link"
          pending={create.isPending}
          error={create.error}
          fields={FIELDS}
          send={(form) =>
            create.mutate({
              body: {
                team_id: team.id,
                email: String(form.get('email')),
                send_email: wantsEmail(form),
                ...readGrant(form),
                ends_at: readEnd(form),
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
          <GrantFields team_id={team.id} permission="invites.create" error={create.error} />
          <LastDay />
          <SendEmail />
        </FormWindow>
      )}
      {made && <MadeLink made={made} close={() => setMade(undefined)} />}
    </>
  )
}

function OpenInvites({ team }: { team: Team }) {
  const invites = useInvites(team.id)
  const names = useNames(team.id)
  const now = useNow()
  const [made, setMade] = useState<Made>()
  return (
    <Load query={invites}>
      {(items) => (
        <>
          {made && <MadeLink made={made} close={() => setMade(undefined)} />}
          {items.length > 0 && (
            <Section title="Open invites">
              <Table
                label="Open invites"
                rows={items}
                id={(invite) => invite.id}
                empty=""
                columns={[
                  {
                    title: 'Email',
                    cell: (invite) => <Named icon={<Face icon={Mail} />}>{invite.email}</Named>,
                  },
                  {
                    title: 'Role',
                    cell: (invite) => <RoleCell {...names.said(invite)} ends_at={invite.ends_at} />,
                  },
                  {
                    title: 'Where',
                    wideOnly: true,
                    cell: (invite) => <span className="text-muted">{names.whereOf(invite)}</span>,
                  },
                  {
                    title: 'Link ends',
                    wideOnly: true,
                    cell: (invite) => (
                      <span className="text-muted">
                        {invite.expires_at <= now ? 'Too old' : <When at={invite.expires_at} />}
                      </span>
                    ),
                  },
                ]}
                actions={(invite) => (
                  <>
                    {invite.expires_at <= now && !(invite.ends_at && invite.ends_at <= now) && (
                      <NewLink invite={invite} done={setMade} />
                    )}
                    <TakeBack invite={invite} />
                  </>
                )}
              />
            </Section>
          )}
        </>
      )}
    </Load>
  )
}

/** For an invite whose link is too old. */
function NewLink({ invite, done }: { invite: Invite; done: (made?: Made) => void }) {
  const [asking, setAsking] = useState(false)
  const can = useCan()
  const create = useCreateInvite((link) => {
    setAsking(false)
    done(link)
  })
  if (!can('invites.create', invite)) return null
  const { team_id, email, role_id, project_id, environment_id, ends_at } = invite
  return (
    <>
      <IconButton
        icon={Link2}
        label={`Make a new link for ${email}`}
        onClick={() => setAsking(true)}
      />
      {asking && (
        <FormWindow
          title={`Make a new link for ${email}?`}
          action="Make invite link"
          pending={create.isPending}
          error={create.error}
          fields={[]}
          send={(form) =>
            create.mutate({
              body: {
                team_id,
                email,
                role_id,
                project_id,
                environment_id,
                ends_at,
                send_email: wantsEmail(form),
              },
            })
          }
          close={() => {
            create.reset()
            setAsking(false)
          }}
        >
          <p>The role and the place stay the same. The link works for 7 days.</p>
          <SendEmail />
        </FormWindow>
      )}
    </>
  )
}

function TakeBack({ invite }: { invite: Invite }) {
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
  if (!can('invites.delete', invite)) return null
  return (
    <>
      <IconButton
        look="danger-soft"
        icon={Trash2}
        label={`Take back the invite for ${invite.email}`}
        onClick={() => setAsking(true)}
      />
      {asking && (
        <Confirm
          look="danger"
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
    </>
  )
}
