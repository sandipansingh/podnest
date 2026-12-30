import { useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api } from '../../api/client'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'

export default function Projects() {
  const projects = api.useQuery('get', '/projects')
  const [adding, setAdding] = useState(false)
  return (
    <Screen
      title="Projects"
      actions={!adding && <Button onClick={() => setAdding(true)}>New project</Button>}
    >
      {adding && <NewProject close={() => setAdding(false)} />}
      <Load query={projects}>
        {({ items }) =>
          items.length === 0 ? (
            <Empty>You have no projects yet.</Empty>
          ) : (
            <ul className="divide-y divide-line rounded-md border border-line bg-panel">
              {items.map((project) => (
                <li key={project.id} className="px-4 py-3">
                  {project.name}
                </li>
              ))}
            </ul>
          )
        }
      </Load>
    </Screen>
  )
}

function NewProject({ close }: { close: () => void }) {
  const queries = useQueryClient()
  const me = api.useQuery('get', '/me')
  // Choosing between several teams comes with the screens for teams.
  const teamId = me.data?.teams[0]?.id
  const create = api.useMutation('post', '/projects', {
    onSuccess: async () => {
      await queries.invalidateQueries({ queryKey: ['get', '/projects'] })
      close()
    },
  })
  return (
    <form
      className="flex max-w-sm flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const name = String(new FormData(event.currentTarget).get('name') ?? '')
        if (teamId) create.mutate({ body: { team_id: teamId, name } })
      }}
    >
      <Field label="Name" name="name" required error={create.error} />
      <Problem error={create.error} fields={['name']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={create.isPending || !teamId}>
          Create project
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
