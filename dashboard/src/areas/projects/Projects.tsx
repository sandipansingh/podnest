import { Link, useLocation, useNavigate } from '@tanstack/react-router'
import { Pin, Plus } from 'lucide-react'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Card, Cards } from '../../ui/Card'
import { Dropdown } from '../../ui/Dropdown'
import { focus, Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { Choices } from '../../ui/Tabs'
import { Tile } from '../../ui/Tile'
import { AppTile } from '../notes/AppTile'
import { Window } from '../../ui/Window'
import { marksOf } from '../map/more'
import { FirstSteps } from './FirstSteps'
import { useProjects, useRefresh, useServices, useTeamNames, useTeamsForNew } from './data'
import { inOrder, keepView, keptView, type Order, ORDERS, type View } from './order'

export default function Projects() {
  const projects = useProjects()
  const services = useServices()
  const teams = useTeamsForNew()
  const [clicked, setAdding] = useState(false)
  const navigate = useNavigate()
  const linked = useLocation().pathname === '/projects/new'
  const adding = teams.length > 0 && (clicked || linked)
  const close = () => {
    setAdding(false)
    if (linked) void navigate({ to: '/projects', replace: true })
  }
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
          {teams.length > 0 && (
            <Button onClick={() => setAdding(true)}>
              <Plus size={16} />
              New project
            </Button>
          )}
        </div>
      }
    >
      {adding && <NewProject teams={teams} close={close} />}
      <Load query={projects}>
        {(items) => (
          <>
            <FirstSteps projects={items} services={services.data} teams={teams} />
            {items.length === 0 ? (
              <Empty
                action={
                  teams.length > 0 && (
                    <Button look="plain" onClick={() => setAdding(true)}>
                      <Plus size={16} />
                      Create your first project
                    </Button>
                  )
                }
              >
                You have no projects yet. Apps and databases live in one.
              </Empty>
            ) : (
              <List projects={items} services={services.data} />
            )}
          </>
        )}
      </Load>
    </Screen>
  )
}

/**
 * With more than one team, each card names its team, and one team can be looked at alone. This
 * browser keeps the order and what is pinned.
 */
function List({ projects, services }: { projects: Project[]; services: Service[] | undefined }) {
  const names = useTeamNames()
  const [clicked, setTeam] = useState('')
  const teams = [...names].filter(([id]) => projects.some((one) => one.team_id === id))
  // The last project of a team can go while the team is chosen.
  const team = teams.length > 1 && teams.some(([id]) => id === clicked) ? clicked : ''
  const [view, setView] = useState(keptView)
  const change = (edit: Partial<View>) => {
    const next = { ...view, ...edit }
    keepView(next)
    setView(next)
  }
  const pin = ({ id }: Project) => {
    const { pins } = view
    change({ pins: pins.includes(id) ? pins.filter((one) => one !== id) : [...pins, id] })
  }
  return (
    <>
      {projects.length > 1 && (
        <Dropdown
          place="w-52"
          aria-label="Order"
          value={view.order}
          onChange={({ target }) => change({ order: target.value as Order })}
          className="h-9 rounded-md border border-line-strong/80 bg-page pl-3"
        >
          {Object.entries(ORDERS).map(([order, title]) => (
            <option key={order} value={order}>
              {title}
            </option>
          ))}
        </Dropdown>
      )}
      {teams.length > 1 && (
        <Choices
          label="Team"
          chosen={team}
          choose={setTeam}
          choices={[{ id: '', title: 'All teams' }, ...teams.map(([id, title]) => ({ id, title }))]}
        />
      )}
      <Cards label="Projects">
        {inOrder(projects, services, view)
          .filter((one) => !team || one.team_id === team)
          .map((one) => (
            <ProjectCard
              key={one.id}
              project={one}
              services={services}
              team={names.size > 1 ? names.get(one.team_id) : undefined}
              pinned={view.pins.includes(one.id)}
              // One project alone is always first.
              pin={projects.length > 1 ? () => pin(one) : undefined}
            />
          ))}
      </Cards>
    </>
  )
}

/** So many marks fit on a card on a phone. */
const SHOWN = 6

/** `services` come later than the projects, so the card is there without them first. */
function ProjectCard(props: {
  project: Project
  services: Service[] | undefined
  /** Only when there is more than one. */
  team?: string
  pinned: boolean
  pin?: () => void
}) {
  const { project } = props
  const services = props.services?.filter((one) => one.project_id === project.id)
  const apps = services?.filter((one) => one.kind === 'app') ?? []
  const live = apps.filter((one) => one.live_deploy_id).length
  return (
    <Card
      to={`/projects/${project.id}`}
      title={project.name}
      icon={<Tile name={project.name} />}
      about={props.team}
      action={
        props.pin && (
          <button
            type="button"
            aria-label={`Pin ${project.name}`}
            title={props.pinned ? 'Pinned. Click to take the pin away' : 'Pin to the top'}
            aria-pressed={props.pinned}
            onClick={props.pin}
            className="grid size-8 cursor-pointer place-items-center rounded-md text-muted hover:bg-selected hover:text-text aria-pressed:text-text"
          >
            <Pin size={16} fill={props.pinned ? 'currentColor' : 'none'} />
          </button>
        )
      }
    >
      {services && services.length > 0 && (
        <span className="flex w-full items-center gap-2 pb-2">
          {services.slice(0, SHOWN).map((one) => (
            <AppTile key={one.id} id={one.id} size="small" of={marksOf(one)} />
          ))}
          {services.length > SHOWN && `+${services.length - SHOWN}`}
        </span>
      )}
      <span>
        {services && `${services.length} ${services.length === 1 ? 'service' : 'services'}`}
      </span>
      {apps.length > 0 && (
        <Status quiet look={live === apps.length ? 'live' : 'asleep'}>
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
    <Window title="New project" close={close}>
      <form
        className="flex flex-col gap-5"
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
        <div className="flex justify-end gap-2">
          <Button look="quiet" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={create.isPending}>
            Create project
          </Button>
        </div>
      </form>
    </Window>
  )
}
