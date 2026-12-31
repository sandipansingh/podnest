import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { Section } from '../teams/parts'
import { useTags } from './data'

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
                  <p className="text-muted">
                    There are no tags yet. Make some under{' '}
                    <Link to="/tags" className="underline">
                      Tags
                    </Link>
                    .
                  </p>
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
                  <fieldset disabled={!mayEdit} className="flex flex-col items-start gap-3">
                    <legend className="sr-only">Tags of {app.name}</legend>
                    {items.map((tag) => (
                      <Check
                        key={tag.id}
                        label={tag.name}
                        name="tag"
                        value={tag.id}
                        defaultChecked={chosen.has(tag.id)}
                      />
                    ))}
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
