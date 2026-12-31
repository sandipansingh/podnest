import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Role, Team } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { useMembers, useRoles } from './data'
import { Rights } from './Grant'
import { PermissionPicker } from './PermissionPicker'
import { List, Section } from './parts'
import { mayGive } from './permissions'

export default function Roles({ team }: { team: Team }) {
  const roles = useRoles(team.id)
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
  return (
    <Section
      title="Roles"
      actions={
        can('roles.create', { team_id: team.id }) &&
        !adding && (
          <Button look="plain" onClick={() => setAdding(true)}>
            New role
          </Button>
        )
      }
    >
      {adding && (
        <RoleForm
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
          <List>
            {items.map((role) => (
              <li key={role.id} className="px-4 py-3">
                <Row role={role} team={team} />
              </li>
            ))}
          </List>
        )}
      </Load>
    </Section>
  )
}

type RoleFormProps = {
  team_id: string
  role?: Role
  action: string
  pending: boolean
  error: unknown
  send: (role: { name: string; permissions: string[] }) => void
  close: () => void
}

function RoleForm(props: RoleFormProps) {
  const [permissions, setPermissions] = useState(props.role?.permissions ?? [])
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
          defaultValue={props.role?.name}
          error={props.error}
        />
      </div>
      <PermissionPicker
        value={permissions}
        onChange={setPermissions}
        place={{ team_id: props.team_id }}
        error={props.error}
      />
      <Problem error={props.error} fields={['name', 'permissions']} />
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

function Row({ role, team }: { role: Role; team: Team }) {
  const [open, setOpen] = useState<'change' | 'delete'>()
  const refresh = useRefresh()
  const members = useMembers(team.id)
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
  const people = new Set(
    members.data?.filter((one) => one.role_id === role.id).map((one) => one.user_id),
  ).size

  if (open === 'change') {
    return (
      <>
        {people > 0 && (
          <p className="mb-3 text-muted">
            It changes at once for {people} {people === 1 ? 'person' : 'people'}.
          </p>
        )}
        <RoleForm
          team_id={team.id}
          role={role}
          action="Save role"
          pending={change.isPending}
          error={change.error}
          send={(body) => change.mutate({ params, body })}
          close={close}
        />
      </>
    )
  }
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="min-w-0 flex-1 basis-60">
        <h3 className="font-medium break-words">
          {role.name}
          {role.built_in && <span className="font-normal text-muted"> (built in)</span>}
        </h3>
        <p className="break-words text-muted">
          <Rights role={role} />
        </p>
      </div>
      {!role.built_in && can('roles.update', place) && mayGive(mine, role.permissions, place) && (
        <Button look="plain" aria-label={`Change ${role.name}`} onClick={() => setOpen('change')}>
          Change
        </Button>
      )}
      {!role.built_in && can('roles.delete', place) && (
        <Button look="plain" aria-label={`Delete ${role.name}`} onClick={() => setOpen('delete')}>
          Delete
        </Button>
      )}
      {open === 'delete' && (
        <Confirm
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
    </div>
  )
}
