import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { DatabaseRehearsal, Project, Service } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useNow } from '../../ui/now'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { lastTry } from './words'

/** Tries the command before going live on a copy of the database first. Only for apps with one. */
export function Rehearsal({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const params = { path: { id: app.id } }
  const rehearsal = api.useQuery(
    'get',
    '/services/{id}/database-rehearsal',
    { params },
    { refetchInterval: 10_000 },
  )
  const has = Boolean((app.settings as { before_live_command?: string }).before_live_command)
  if (!has && !rehearsal.data?.on) return null
  return (
    <Section title="Database changes" about="Experimental.">
      <Panel>
        <Load query={rehearsal}>
          {(saved) => (
            <Choice
              key={String(saved.on)}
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

type ChoiceProps = { app: Service; saved: DatabaseRehearsal; mayEdit: boolean }

function Choice({ app, saved, mayEdit }: ChoiceProps) {
  const [on, setOn] = useState(saved.on)
  const now = useNow()
  const refresh = useRefresh()
  const change = useAskFirst<{ on: boolean }>({
    send: async (body, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/database-rehearsal', { params, body })).data
    },
    title: 'Stop trying the command on a copy?',
    action: 'Stop trying it',
    done: async (answer) => {
      offerUndo('Saved.', answer)
      await refresh()
    },
  })
  const same = on === saved.on
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        if (!same) change.ask({ on })
      }}
    >
      <fieldset disabled={!mayEdit} className="flex max-w-2xl flex-col gap-5">
        <Check
          label="Try the command before going live on a copy of the database first"
          name="on"
          checked={on}
          onChange={(event) => setOn(event.target.checked)}
          hint="Each deploy restores the newest good backup into a copy and runs the command there. The command reaches only the copy, not the internet or other services. If it fails, the deploy stops and the real database is not touched. Works with PostgreSQL, MySQL and MariaDB. Deploys take longer, and the server needs room for the copy."
        />
        {saved.last && (
          <p className="text-sm text-muted">
            {lastTry(saved.last, now)}{' '}
            <Link
              to="/deploys/$deployId"
              params={{ deployId: saved.last.deploy_id }}
              className="underline"
            >
              Open the deploy
            </Link>
          </p>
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
