import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useRefresh, useServices } from '../projects/data'

/** Lets an app wait until others of its environment are live. */
export function DeployAfter({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const services = useServices(project.id)
  const saved = api.useQuery('get', '/services/{id}/deploy-after', {
    params: { path: { id: app.id } },
  })
  const others = services.data?.filter(
    (one) =>
      one.id !== app.id &&
      one.environment_id === app.environment_id &&
      (one.kind === 'app' || one.kind === 'compose'),
  )
  if (!others?.length) return null
  return (
    <Section
      title="Order of deploys"
      about="When several apps are deployed at the same time, such as by one push or with Deploy all, this one starts only once the chosen ones are live. If one of them fails, this app keeps its old version."
    >
      <Panel>
        <Load query={saved}>
          {({ services: before }) => (
            <Choice
              key={before.join()}
              app={app}
              others={others}
              before={before}
              mayEdit={can('services.update', { ...app, team_id: project.team_id })}
            />
          )}
        </Load>
      </Panel>
    </Section>
  )
}

type ChoiceProps = { app: Service; others: Service[]; before: string[]; mayEdit: boolean }

function Choice({ app, others, before, mayEdit }: ChoiceProps) {
  // One that was deleted or moved away since then means nothing any more.
  const known = before.filter((id) => others.some((one) => one.id === id))
  const [chosen, setChosen] = useState(known)
  const refresh = useRefresh()
  const save = api.useMutation('put', '/services/{id}/deploy-after', {
    onSuccess: async (answer) => {
      offerUndo('Saved.', answer)
      await refresh()
    },
  })
  const same = chosen.length === known.length && chosen.every((id) => known.includes(id))
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        if (same) return
        save.mutate({ params: { path: { id: app.id } }, body: { services: chosen } })
      }}
    >
      <fieldset disabled={!mayEdit} className="flex max-w-2xl flex-col gap-5">
        {others.map((one) => (
          <Check
            key={one.id}
            label={`Wait for ${one.name}`}
            name={one.id}
            checked={chosen.includes(one.id)}
            onChange={(event) =>
              setChosen(
                event.target.checked ? [...chosen, one.id] : chosen.filter((id) => id !== one.id),
              )
            }
          />
        ))}
        <Problem error={save.error} />
        {mayEdit && (
          <Button
            look="plain"
            type="submit"
            className="self-start"
            disabled={same || save.isPending}
          >
            Save
          </Button>
        )}
      </fieldset>
    </form>
  )
}
