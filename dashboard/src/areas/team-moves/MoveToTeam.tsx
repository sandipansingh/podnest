import { Link } from '@tanstack/react-router'
import { Check, LoaderCircle, TriangleAlert, Users } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, TeamMove } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { Window } from '../../ui/Window'
import { useRefresh, useServices } from '../projects/data'
import { useTeams } from '../teams/data'
import { cleanUp, withLinks } from './words'

type Team = { id: string; name: string }

/** Giving a project to another team, on its settings. Only for people who may do it in both. */
export function MoveToTeam({ project }: { project: Project }) {
  const can = useCan()
  const teams = useTeams()
  const [open, setOpen] = useState(false)
  const others = (teams.data ?? []).filter(
    ({ id }) => id !== project.team_id && can('projects.create', { team_id: id }),
  )
  if (others.length === 0) return null
  return (
    <Section title="Team">
      <List>
        <Row
          title="Move to another team"
          about="Such as from an agency to its client. Everything goes on running."
        >
          <Button look="plain" onClick={() => setOpen(true)}>
            <Users size={16} />
            Move project
          </Button>
          {open && <MoveWindow project={project} teams={others} close={() => setOpen(false)} />}
        </Row>
      </List>
    </Section>
  )
}

type WindowProps = { project: Project; teams: Team[]; close: () => void }

function MoveWindow({ project, teams, close }: WindowProps) {
  const [team, setTeam] = useState(teams[0]!)
  const refresh = useRefresh()
  const params = { path: { id: project.id } }
  const look = api.useQuery(
    'get',
    '/projects/{id}/team-move',
    { params: { ...params, query: { team_id: team.id } } },
    {
      gcTime: 0,
      refetchInterval: ({ state: { data } }) =>
        data?.preparing || data?.blockers.length ? 2000 : false,
    },
  )
  const prepare = api.useMutation('post', '/projects/{id}/team-move/prepare', {
    onSettled: () => look.refetch(),
  })
  const move = api.useMutation('post', '/projects/{id}/team-move', {
    onSuccess: async (answer) => {
      offerUndo(`${project.name} now belongs to ${team.name}.`, answer)
      close()
      await refresh()
    },
    // Something may have started in between, and the list says what.
    onError: () => look.refetch(),
  })
  const body = { team_id: team.id }
  const { data } = look
  const ready = data && !look.isFetching && data.blockers.length === 0 && !data.prepare
  const canPrepare = data?.prepare && data.blockers.length === 0
  return (
    <Window title={`Move ${project.name} to another team`} close={close}>
      <Select
        ref={focus}
        label="Team"
        name="team_id"
        value={team.id}
        disabled={data?.preparing || move.isPending}
        onChange={(event) => {
          prepare.reset()
          move.reset()
          setTeam(teams.find(({ id }) => id === event.target.value)!)
        }}
      >
        {teams.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </Select>
      <Load query={look}>{(found) => <Found look={found} project={project} />}</Load>
      <Problem error={prepare.error ?? move.error} />
      <div className="flex flex-wrap justify-end gap-2">
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
        {canPrepare ? (
          <Button
            look="warn"
            disabled={data.preparing || prepare.isPending}
            onClick={() => prepare.mutate({ params, body })}
          >
            {data.preparing && <LoaderCircle size={16} className="motion-safe:animate-spin" />}
            {data.preparing
              ? 'Cleaning up'
              : data.prepare?.versions
                ? 'Remove and clean up'
                : 'Clean up'}
          </Button>
        ) : (
          <Button
            disabled={!ready || move.isPending || move.isSuccess}
            onClick={() => move.mutate({ params, body })}
          >
            Move project
          </Button>
        )}
      </div>
    </Window>
  )
}

/** What stands in the way first, then what to know. */
function Found({ look, project }: { look: TeamMove; project: Project }) {
  const services = useServices(project.id).data ?? []
  const { blockers, prepare, problem, stays, warnings } = look
  return (
    <div className="flex max-h-[55vh] flex-col gap-4 overflow-y-auto" aria-live="polite">
      {blockers.length > 0 && (
        <Part
          title="Change this first"
          icon={<TriangleAlert size={16} className="shrink-0 text-failed" />}
          items={blockers.map((text) => (
            <Linked key={text} parts={withLinks(text, project.id, services)} />
          ))}
        />
      )}
      {blockers.length === 0 && prepare && (
        <Part
          title="Podnest has to clean up first"
          icon={<TriangleAlert size={16} className="shrink-0 text-building" />}
          items={cleanUp(prepare)}
        >
          {problem && (
            <p className="rounded-sm bg-failed-bg px-3 py-2 text-failed">
              The last clean-up failed: <span className="font-mono break-words">{problem}</span>
            </p>
          )}
        </Part>
      )}
      {blockers.length === 0 && !prepare && (
        <p className="flex items-center gap-2 font-medium">
          <Check size={16} className="shrink-0 text-live motion-safe:animate-pop" />
          Ready to move
        </p>
      )}
      {stays.length > 0 && <Part muted title="Stays with the old team, or ends" items={stays} />}
      <Part muted title="Good to know" items={warnings} />
    </div>
  )
}

function Linked({ parts }: { parts: ReturnType<typeof withLinks> }) {
  return parts.map(({ text, to }, at) =>
    to ? (
      <Link key={at} to={to} className="underline">
        {text}
      </Link>
    ) : (
      text
    ),
  )
}

type PartProps = {
  title: string
  icon?: ReactNode
  /** For what only informs. What has to happen stays bright. */
  muted?: boolean
  items: ReactNode[]
  children?: ReactNode
}

function Part({ title, icon, muted, items, children }: PartProps) {
  return (
    <div className="flex flex-col gap-2">
      <h3 className="flex items-center gap-2 font-medium">
        {icon}
        {title}
      </h3>
      <ul className={`flex list-disc flex-col gap-1 pl-5 ${muted ? 'text-muted' : ''}`}>
        {items.map((item, at) => (
          <li key={at} className="break-words">
            {item}
          </li>
        ))}
      </ul>
      {children}
    </div>
  )
}
