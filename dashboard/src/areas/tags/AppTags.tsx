import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service, Tag } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import { Name, useTags } from './data'

/** Which tags an app has, on its settings. */
export function AppTags({ app, project }: { app: Service; project: Project }) {
  const params = { path: { id: app.id } }
  const all = useTags()
  const has = api.useQuery('get', '/services/{id}/tags', { params })
  const can = useCan()
  const refresh = useRefresh()
  const place = {
    team_id: project.team_id,
    project_id: project.id,
    environment_id: app.environment_id,
  }
  const mayEdit = can('services.update', place)
  const save = api.useMutation('put', '/services/{id}/tags', {
    onSuccess: async (answer) => {
      offerUndo(`The tags of ${app.name} were saved.`, answer)
      await refresh()
    },
  })
  return (
    <Section title="Tags">
      <Load query={all}>
        {(tags) => (
          <Load query={has}>
            {(mine) => {
              const chosen = new Set(mine.map((tag) => tag.id))
              // Somebody with a role in only one project sees only the tags of its apps.
              const known = new Map([...tags, ...mine].map((tag) => [tag.id, tag]))
              const items = [...known.values()]
                .filter((tag) => tag.team_id === project.team_id)
                .toSorted((a, b) => a.name.localeCompare(b.name))
              if (items.length === 0) {
                return (
                  <Empty>
                    There are no tags yet. Make some under{' '}
                    <Link to="/tags" className="text-text underline">
                      Tags
                    </Link>
                    .
                  </Empty>
                )
              }
              return (
                <form
                  // New values from the server, for example after an undo, start the form again.
                  key={[...chosen].join()}
                  onSubmit={(event) => {
                    event.preventDefault()
                    const tag_ids = new FormData(event.currentTarget).getAll('tag').map(String)
                    save.mutate({ params, body: { tag_ids } })
                  }}
                >
                  <fieldset
                    disabled={!mayEdit}
                    className="flex min-w-0 flex-col items-start gap-4 rounded-md border border-line bg-panel p-4"
                  >
                    <legend className="sr-only">Tags of {app.name}</legend>
                    <div className="flex flex-wrap gap-2">
                      {items.map((tag) => (
                        <Choice key={tag.id} tag={tag} chosen={chosen.has(tag.id)} />
                      ))}
                    </div>
                    <Problem error={save.error} />
                    {mayEdit && (
                      <Button type="submit" look="plain" disabled={save.isPending}>
                        Save tags
                      </Button>
                    )}
                  </fieldset>
                </form>
              )
            }}
          </Load>
        )}
      </Load>
    </Section>
  )
}

function Choice({ tag, chosen }: { tag: Tag; chosen: boolean }) {
  return (
    <label className="flex min-h-9 min-w-0 cursor-pointer items-center gap-2 rounded-md border border-line-strong/70 bg-raised px-3 py-1.5 transition-colors hover:border-line-strong hover:bg-selected has-checked:border-muted has-checked:bg-selected has-disabled:cursor-default">
      <input
        type="checkbox"
        name="tag"
        value={tag.id}
        defaultChecked={chosen}
        className="accent-button"
      />
      <Name tag={tag} />
    </label>
  )
}
