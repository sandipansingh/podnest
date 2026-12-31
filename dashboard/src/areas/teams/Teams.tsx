import { Link, useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Team } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { useTeams } from './data'
import { List } from './parts'

export default function Teams() {
  const teams = useTeams()
  const can = useCan()
  const [adding, setAdding] = useState(false)
  return (
    <Screen
      title="Teams"
      actions={
        can('teams.create') && !adding && <Button onClick={() => setAdding(true)}>New team</Button>
      }
    >
      {adding && <NewTeam close={() => setAdding(false)} />}
      <Load query={teams}>
        {(items) =>
          items.length === 0 ? (
            <Empty>You are not in a team. Ask someone to invite you.</Empty>
          ) : (
            <List>
              {items.map((team) => (
                <li key={team.id} className="flex items-center gap-3 px-4 py-3">
                  <Logo team={team} />
                  <Link
                    to={`/teams/${team.id}`}
                    className="min-w-0 font-medium break-words hover:underline"
                  >
                    {team.name}
                  </Link>
                  {team.require_sso && (
                    <span className="ml-auto text-muted">Company login only</span>
                  )}
                </li>
              ))}
            </List>
          )
        }
      </Load>
    </Screen>
  )
}

export function Logo({ team }: { team: Team }) {
  return team.logo ? <img src={team.logo} alt="" className="size-6 object-contain" /> : null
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
    <Panel>
      <form
        className="flex max-w-sm flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const name = String(new FormData(event.currentTarget).get('name'))
          create.mutate({ body: { name } })
        }}
      >
        <Field
          ref={focus}
          label="Name"
          name="name"
          hint="You become its Owner. Only the owner of this install can make teams."
          required
          error={create.error}
        />
        <Problem error={create.error} fields={['name']} />
        <div className="flex gap-2">
          <Button type="submit" disabled={create.isPending}>
            Create team
          </Button>
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
        </div>
      </form>
    </Panel>
  )
}
