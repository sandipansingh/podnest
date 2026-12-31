import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { DeployWait as Wait, Project, Service } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'

/** Lets pushes wait until their tests passed. Only apps from a GitHub connection can. */
export function DeployWait({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const git = app.source?.kind === 'github' && Boolean(app.source.connection_id)
  const params = { path: { id: app.id } }
  const wait = api.useQuery('get', '/services/{id}/deploy-wait', { params }, { enabled: git })
  if (!git) return null
  return (
    <Section title="Tests" about="Experimental: this was not tried with a real account yet.">
      <Panel>
        <Load query={wait}>
          {(saved) => (
            <Choice
              key={`${saved.on} ${saved.without_tests}`}
              app={app}
              saved={saved}
              mayEdit={can('services.update', { ...app, team_id: project.team_id })}
            />
          )}
        </Load>
      </Panel>
    </Section>
  )
}

type Wanted = Pick<Wait, 'on' | 'without_tests'>

function Choice({ app, saved, mayEdit }: { app: Service; saved: Wait; mayEdit: boolean }) {
  const [on, setOn] = useState(saved.on)
  const [without, setWithout] = useState(saved.without_tests)
  const refresh = useRefresh()
  const change = useAskFirst<Wanted>({
    send: async (body, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/deploy-wait', { params, body })).data
    },
    title: 'Stop waiting for the tests?',
    action: 'Stop waiting',
    done: async (answer) => {
      offerUndo('Saved.', answer)
      await refresh()
    },
  })
  const wanted = { on, without_tests: on && without }
  const same = wanted.on === saved.on && wanted.without_tests === saved.without_tests
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        if (!same) change.ask(wanted)
      }}
    >
      <fieldset disabled={!mayEdit} className="flex max-w-2xl flex-col gap-5">
        <Check
          label="Deploy a push only after its tests passed"
          name="on"
          checked={on}
          onChange={(event) => setOn(event.target.checked)}
          hint="Podnest waits for everything that GitHub shows next to the commit, such as GitHub Actions. If something fails, the version is not deployed. Deploy in Podnest never waits, and neither do deploy hooks and previews."
        />
        {on && (
          <div className="pl-6">
            <Check
              label="Also deploy versions without any test"
              name="without_tests"
              checked={without}
              onChange={(event) => setWithout(event.target.checked)}
              hint="After 3 minutes, in case the tests start late. Useful if your tests do not run for every change."
            />
          </div>
        )}
        <Problem error={change.error} />
        {mayEdit && (
          <Button
            look="plain"
            type="submit"
            className="self-start"
            disabled={same || change.pending}
          >
            Save
          </Button>
        )}
      </fieldset>
      {change.question}
    </form>
  )
}
