import { Link, useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, Field, Load, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { Table, Tools } from '../../ui/Table'
import { useProjects, useRefresh } from '../projects/data'
import { useTeams } from './data'
import { FormWindow, Named, TeamTile } from './parts'
import { WithoutTeam } from './WithoutTeam'

export default function Teams() {
  const teams = useTeams()
  const projects = useProjects()
  const mine = api.useQuery('get', '/me').data?.teams ?? []
  const can = useCan()
  const [adding, setAdding] = useState(false)
  const [text, find] = useState('')
  // Somebody can have several roles in one team, each for another project.
  const rolesIn = (id: string) => [
    ...new Set(mine.filter((role) => role.id === id).map((role) => role.role)),
  ]
  return (
    <Screen
      title="Teams"
      about="People work together in a team. Projects, servers and API keys belong to one."
      actions={can('teams.create') && <Button onClick={() => setAdding(true)}>New team</Button>}
    >
      {adding && <NewTeam close={() => setAdding(false)} />}
      <Load query={teams}>
        {(items) => (
          <>
            {items.length > 1 && <Tools label="Find a team" text={text} find={find} />}
            <Table
              label="Teams"
              rows={items.filter((team) => team.name.toLowerCase().includes(text.toLowerCase()))}
              id={(team) => team.id}
              empty={
                text
                  ? 'No team has this name.'
                  : 'You are not in a team. Ask someone to invite you.'
              }
              columns={[
                {
                  title: 'Team',
                  cell: (team) => (
                    <Named icon={<TeamTile team={team} />}>
                      <Link to={`/teams/${team.id}`} className="hover:underline">
                        {team.name}
                      </Link>
                    </Named>
                  ),
                },
                { title: 'Your role', cell: (team) => rolesIn(team.id).join(', ') },
                {
                  title: 'Sign-in',
                  wideOnly: true,
                  cell: (team) =>
                    team.require_sso ? (
                      <Status look="live">Company login only</Status>
                    ) : (
                      <span className="text-muted">Every way</span>
                    ),
                },
                {
                  title: 'Projects',
                  wideOnly: true,
                  right: true,
                  cell: (team) =>
                    projects.data?.filter((project) => project.team_id === team.id).length,
                },
              ]}
            />
          </>
        )}
      </Load>
      <WithoutTeam />
    </Screen>
  )
}

function NewTeam({ close }: { close: () => void }) {
  const navigate = useNavigate()
  const refresh = useRefresh()
  const create = api.useMutation('post', '/teams', {
    onSuccess: async (answer) => {
      offerUndo('The team was created.', answer)
      // The rights in the new team are needed to show its page.
      await refresh()
      if ('id' in answer) await navigate({ to: `/teams/${String(answer.id)}` })
      close()
    },
  })
  return (
    <FormWindow
      title="New team"
      action="Create team"
      pending={create.isPending}
      error={create.error}
      fields={['name']}
      send={(form) => create.mutate({ body: { name: String(form.get('name')) } })}
      close={close}
    >
      <Field
        ref={focus}
        label="Name"
        name="name"
        hint="You become its Owner. Only the owner of this install can make teams."
        required
        error={create.error}
      />
    </FormWindow>
  )
}
