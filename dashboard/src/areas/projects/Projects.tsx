import { Link, useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { allows } from '../../api/access'
import { api } from '../../api/client'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { focus, Select } from '../../ui/fields'
import { useProjects, useRefresh } from './data'

export default function Projects() {
  const projects = useProjects()
  const teams = useTeamsForNew()
  const [adding, setAdding] = useState(false)
  return (
    <Screen
      title="Projects"
      actions={
        <div className="flex items-center gap-4">
          <Link to="/projects/bin" className="text-muted hover:text-text">
            Bin
          </Link>
          {!adding && teams.length > 0 && (
            <Button onClick={() => setAdding(true)}>New project</Button>
          )}
        </div>
      }
    >
      {adding && <NewProject teams={teams} close={() => setAdding(false)} />}
      <Load query={projects}>
        {(items) =>
          items.length === 0 ? (
            <Empty>You have no projects yet.</Empty>
          ) : (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((project) => (
                <li key={project.id}>
                  <Link to={`/projects/${project.id}`} className="block px-4 py-3 break-words">
                    {project.name}
                  </Link>
                </li>
              ))}
            </ul>
          )
        }
      </Load>
    </Screen>
  )
}

/** The teams in which this person may create projects, each once. */
function useTeamsForNew() {
  const roles = api.useQuery('get', '/me').data?.teams ?? []
  const names = new Map(roles.map(({ id, name }) => [id, name]))
  return [...names]
    .filter(([team_id]) => allows(roles, 'projects.create', { team_id }))
    .map(([id, name]) => ({ id, name }))
}

type NewProjectProps = { teams: { id: string; name: string }[]; close: () => void }

function NewProject({ teams, close }: NewProjectProps) {
  const refresh = useRefresh()
  const navigate = useNavigate()
  const create = api.useMutation('post', '/projects', {
    onSuccess: async (made) => {
      void refresh()
      if ('id' in made) await navigate({ to: `/projects/${made.id}` })
    },
  })
  return (
    <form
      className="flex max-w-sm flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        const team_id = String(form.get('team_id') ?? teams[0]?.id)
        create.mutate({ body: { team_id, name: String(form.get('name')) } })
      }}
    >
      <Field label="Name" name="name" required ref={focus} error={create.error} />
      {teams.length > 1 && (
        <Select label="Team" name="team_id" error={create.error}>
          {teams.map((team) => (
            <option key={team.id} value={team.id}>
              {team.name}
            </option>
          ))}
        </Select>
      )}
      <Problem error={create.error} fields={['name']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={create.isPending}>
          Create project
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
