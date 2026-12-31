import { Link, useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Card, Cards } from '../../ui/Card'
import { focus, Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { Tile } from '../../ui/Tile'
import { marksOf } from '../map/more'
import { useProjects, useRefresh, useServices, useTeamsForNew } from './data'

export default function Projects() {
  const projects = useProjects()
  const services = useServices()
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
          {teams.length > 0 && (
            <Link to="/import" className="text-muted hover:text-text">
              Import
            </Link>
          )}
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
            <Cards label="Projects">
              {items.map((project) => (
                <ProjectCard key={project.id} project={project} services={services.data} />
              ))}
            </Cards>
          )
        }
      </Load>
    </Screen>
  )
}

/** So many marks fit on a card on a phone. */
const SHOWN = 6

/** `services` come later than the projects, so the card is there without them first. */
function ProjectCard(props: { project: Project; services: Service[] | undefined }) {
  const { project } = props
  const services = props.services?.filter((one) => one.project_id === project.id)
  const apps = services?.filter((one) => one.kind === 'app') ?? []
  const live = apps.filter((one) => one.live_deploy_id).length
  return (
    <Card to={`/projects/${project.id}`} title={project.name} icon={<Tile name={project.name} />}>
      {services && services.length > 0 && (
        <span className="flex w-full items-center gap-2 pb-2">
          {services.slice(0, SHOWN).map((one) => (
            <Tile key={one.id} size="small" of={marksOf(one)} />
          ))}
          {services.length > SHOWN && `+${services.length - SHOWN}`}
        </span>
      )}
      <span>
        {services && `${services.length} ${services.length === 1 ? 'service' : 'services'}`}
      </span>
      {apps.length > 0 && (
        <Status quiet look={live > 0 ? 'live' : 'asleep'}>
          {live === 0
            ? 'Not live'
            : live === apps.length
              ? 'Live'
              : `${live} of ${apps.length} live`}
        </Status>
      )}
    </Card>
  )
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
