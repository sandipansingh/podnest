import { Eye, Pencil, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Role, Team } from '../../api/schema'
import { Button, Field, Load } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { Table } from '../../ui/Table'
import { BarActions } from '../../ui/Trail'
import { useRefresh } from '../projects/data'
import { useMembers, useRoles } from './data'
import { PermissionPicker } from './PermissionPicker'
import { fewRights, FormWindow, IconButton, Named, Rights, Section } from './parts'
import { mayGive } from './permissions'

export default function Roles({ team }: { team: Team }) {
  const roles = useRoles(team.id)
  const members = useMembers(team.id)
  const refresh = useRefresh()
  const can = useCan()
  const [adding, setAdding] = useState(false)
  const create = api.useMutation('post', '/roles', {
    onSuccess: async (answer) => {
      offerUndo('The role was created.', answer)
      await refresh()
      setAdding(false)
    },
  })
  const peopleWith = (role: Role) =>
    new Set(members.data?.filter((one) => one.role_id === role.id).map((one) => one.user_id)).size
  return (
    <Section
      title="Roles"
      about="A role says what somebody may do. Give it for the whole team, or for one project."
    >
      {can('roles.create', { team_id: team.id }) && (
        <BarActions>
          <Button onClick={() => setAdding(true)}>New role</Button>
        </BarActions>
      )}
      {adding && (
        <RoleForm
          title="New role"
          team_id={team.id}
          action="Create role"
          pending={create.isPending}
          error={create.error}
          send={(role) => create.mutate({ body: { team_id: team.id, ...role } })}
          close={() => {
            create.reset()
            setAdding(false)
          }}
        />
      )}
      <Load query={roles}>
        {(items) => (
          <Table
            label="Roles"
            rows={items}
            id={(role) => role.id}
            empty="There are no roles."
            columns={[
              { title: 'Role', cell: (role) => <Named>{role.name}</Named> },
              {
                title: 'What it may do',
                wideOnly: true,
                cell: (role) => <span className="text-muted">{fewRights(role.permissions)}</span>,
              },
              {
                title: 'Kind',
                wideOnly: true,
                cell: (role) => (
                  <span className="text-muted">{role.built_in ? 'Built in' : 'Your own'}</span>
                ),
              },
              { title: 'People', right: true, cell: peopleWith },
            ]}
            actions={(role) => <Actions role={role} team={team} people={peopleWith(role)} />}
          />
        )}
      </Load>
    </Section>
  )
}

type RoleFormProps = {
  title: string
  team_id: string
  role?: Role
  /** How many have it already. */
  people?: number
  action: string
  pending: boolean
  error: unknown
  send: (role: { name: string; permissions: string[] }) => void
  close: () => void
}

function RoleForm({ team_id, role, people = 0, send, ...props }: RoleFormProps) {
  const [permissions, setPermissions] = useState(role?.permissions ?? [])
  return (
    <FormWindow
      wide
      fields={['name', 'permissions']}
      send={(form) => send({ name: String(form.get('name')), permissions })}
      {...props}
    >
      {people > 0 && (
        <p className="text-muted">
          It changes at once for {people} {people === 1 ? 'person' : 'people'}.
        </p>
      )}
      <Field
        ref={focus}
        label="Name"
        name="name"
        required
        defaultValue={role?.name}
        error={props.error}
      />
      <PermissionPicker
        value={permissions}
        onChange={setPermissions}
        place={{ team_id }}
        error={props.error}
      />
    </FormWindow>
  )
}

function Actions({ role, team, people }: { role: Role; team: Team; people: number }) {
  const [open, setOpen] = useState<'see' | 'change' | 'delete'>()
  const refresh = useRefresh()
  const can = useCan()
  const mine = api.useQuery('get', '/me').data?.teams ?? []
  const place = { team_id: team.id }
  const params = { path: { id: role.id } }
  const done = (text: string) => async (answer: unknown) => {
    offerUndo(text, answer)
    await refresh()
    setOpen(undefined)
  }
  const change = api.useMutation('patch', '/roles/{id}', {
    onSuccess: done(`The role ${role.name} was changed.`),
  })
  const remove = api.useMutation('delete', '/roles/{id}', {
    onSuccess: done(`The role ${role.name} was deleted.`),
  })
  const close = () => {
    change.reset()
    remove.reset()
    setOpen(undefined)
  }
  return (
    <>
      <IconButton
        icon={Eye}
        label={`Show what ${role.name} may do`}
        onClick={() => setOpen('see')}
      />
      {!role.built_in && can('roles.update', place) && mayGive(mine, role.permissions, place) && (
        <IconButton icon={Pencil} label={`Change ${role.name}`} onClick={() => setOpen('change')} />
      )}
      {!role.built_in && can('roles.delete', place) && (
        <IconButton
          look="danger-soft"
          icon={Trash2}
          label={`Delete ${role.name}`}
          onClick={() => setOpen('delete')}
        />
      )}
      {open === 'see' && (
        <Rights title={`What ${role.name} may do`} permissions={role.permissions} close={close} />
      )}
      {open === 'change' && (
        <RoleForm
          title={`Change the role ${role.name}`}
          team_id={team.id}
          role={role}
          people={people}
          action="Save role"
          pending={change.isPending}
          error={change.error}
          send={(body) => change.mutate({ params, body })}
          close={close}
        />
      )}
      {open === 'delete' && (
        <Confirm
          look="danger"
          title={`Delete the role ${role.name}?`}
          action="Delete role"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p>This only works while nobody has it.</p>
        </Confirm>
      )}
    </>
  )
}
