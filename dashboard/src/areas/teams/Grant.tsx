import { useState } from 'react'
import { allows, useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Role } from '../../api/schema'
import { Problem } from '../../ui'
import { Select } from '../../ui/fields'
import { useEnvironments, useProjects } from '../projects/data'
import { useRoles } from './data'
import { inWords, mayGive } from './permissions'

/** A role and where it counts. */
export type Given = { role_id: string; project_id: string | null; environment_id: string | null }

type GrantProps = {
  team_id: string
  /** What the person needs in that place, such as `invites.create`. */
  permission: string
  given?: { role_id: string; project_id?: string | null; environment_id?: string | null }
  error: unknown
}

/**
 * The fields for a role and its place. Only offers what this person may give: the server refuses
 * the rest. Read them with `readGrant`.
 */
export function GrantFields({ team_id, permission, given, error }: GrantProps) {
  const [project_id, setProject] = useState(given?.project_id ?? '')
  const [environment_id, setEnvironment] = useState(given?.environment_id ?? '')
  const can = useCan()
  const mine = api.useQuery('get', '/me').data?.teams ?? []
  const projects = useProjects()
  const roles = useRoles(team_id)

  const wholeTeam = can(permission, { team_id })
  const possible = (projects.data ?? []).filter(
    (project) =>
      project.team_id === team_id &&
      // Also a project in which the person may do it for only one environment.
      allows(
        mine.map((role) => ({ ...role, environment_id: null })),
        permission,
        { team_id, project_id: project.id },
      ),
  )
  const place = { team_id, project_id, environment_id }
  const fitting = (roles.data ?? []).filter((role) => mayGive(mine, role.permissions, place))
  // A role that is not offered in this place any more must not stay chosen unseen.
  const [role_id, setRole] = useState(given?.role_id ?? '')
  const chosen = fitting.find((role) => role.id === role_id)

  return (
    <>
      <Problem error={projects.error ?? roles.error} />
      <Select
        label="Where"
        name="project_id"
        error={error}
        value={project_id}
        required={!wholeTeam}
        onChange={(event) => {
          setProject(event.target.value)
          setEnvironment('')
        }}
      >
        <option value="" disabled={!wholeTeam}>
          {wholeTeam ? 'The whole team' : 'Choose a project'}
        </option>
        {possible.map((project) => (
          <option key={project.id} value={project.id}>
            Only {project.name}
          </option>
        ))}
      </Select>
      {project_id && (
        <Environments
          project_id={project_id}
          value={environment_id}
          every={can(permission, { team_id, project_id })}
          onChange={setEnvironment}
          error={error}
        />
      )}
      <Select
        label="Role"
        name="role_id"
        error={error}
        value={chosen?.id ?? ''}
        required
        hint={chosen && <Rights role={chosen} />}
        onChange={(event) => setRole(event.target.value)}
      >
        <option value="" disabled>
          Choose a role
        </option>
        {fitting.map((role) => (
          <option key={role.id} value={role.id}>
            {role.name}
          </option>
        ))}
      </Select>
    </>
  )
}

function Environments(props: {
  project_id: string
  value: string
  every: boolean
  onChange: (id: string) => void
  error: unknown
}) {
  const environments = useEnvironments(props.project_id)
  return (
    <>
      <Problem error={environments.error} />
      <Select
        label="Environment"
        name="environment_id"
        error={props.error}
        required={!props.every}
        value={props.value}
        onChange={(event) => props.onChange(event.target.value)}
      >
        <option value="" disabled={!props.every}>
          {props.every ? 'All environments' : 'Choose an environment'}
        </option>
        {environments.data?.map((environment) => (
          <option key={environment.id} value={environment.id}>
            Only {environment.name}
          </option>
        ))}
      </Select>
    </>
  )
}

export function Rights({ role }: { role: Role }) {
  const words = role.permissions.map(inWords)
  return <>{words.length === 0 ? 'It can do nothing.' : `${words.join(', ')}.`}</>
}

export function readGrant(form: FormData): Given {
  const read = (name: string) => String(form.get(name) ?? '')
  return {
    role_id: read('role_id'),
    project_id: read('project_id') || null,
    environment_id: read('environment_id') || null,
  }
}
