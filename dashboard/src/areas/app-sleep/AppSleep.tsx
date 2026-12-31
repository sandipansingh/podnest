import { Activity, Clock, Hourglass, type LucideIcon, Network } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { AppSleep as Sleep, Project, Service } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { nounOf } from '../projects/noun'
import { timeOf, timesFor } from './times'

type Props = { app: Service; project: Project }

/** Stops an app while nobody visits it. The next visitor wakes it up. */
export default function AppSleep({ app, project }: Props) {
  const params = { path: { id: app.id } }
  const query = api.useQuery(
    'get',
    '/services/{id}/sleep',
    { params },
    // It falls asleep and wakes up by itself.
    { refetchInterval: ({ state }) => (state.data?.after_minutes ? 10_000 : false) },
  )
  return (
    <Load query={query}>
      {(sleep) => (
        <div className="grid grid-cols-1 items-start gap-6 lg:grid-cols-2">
          {/* A new value from the server, for example after an undo, starts the form again. */}
          <Choice key={sleep.after_minutes} app={app} project={project} sleep={sleep} />
          <Facts />
        </div>
      )}
    </Load>
  )
}

function Choice({ app, project, sleep }: Props & { sleep: Sleep }) {
  const refresh = useRefresh()
  const saved = sleep.after_minutes ?? null
  const [minutes, setMinutes] = useState(saved)
  const mayChange = useCan()('services.update', {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  })
  const { ask, pending, error, question } = useAskFirst({
    title: `Let ${app.name} sleep?`,
    action: 'Let it sleep',
    send: async (after_minutes: number | null, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/sleep', { params, body: { after_minutes } })).data
    },
    done: async (answer) => {
      offerUndo(minutes ? `${app.name} may sleep now.` : `${app.name} stays awake now.`, answer)
      await refresh()
    },
  })
  // One that was switched on before the reason came can still be switched off.
  const cannot = sleep.cannot && saved === null
  return (
    <section
      aria-labelledby="sleep-title"
      className="flex flex-col gap-4 rounded-lg border border-line bg-raised p-5 shadow-card"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="sleep-title" className="text-base font-semibold">
          Sleep while nobody visits
        </h2>
        <State sleep={sleep} />
      </div>
      <p className="text-muted">
        Podnest stops the {nounOf(app)} after a while without visitors, so that it uses no memory
        and no processor time. The next visitor wakes it up.
      </p>
      {sleep.cannot && (
        <p>
          This {nounOf(app)} cannot sleep. {sleep.cannot}
        </p>
      )}
      {!cannot && (
        <form
          onSubmit={(event) => {
            event.preventDefault()
            ask(minutes)
          }}
        >
          <fieldset
            disabled={!mayChange}
            className="flex min-w-0 flex-col items-stretch gap-4 sm:max-w-xs"
          >
            <Select
              label="Sleep after"
              name="after_minutes"
              value={minutes ?? ''}
              onChange={({ target }) => setMinutes(target.value ? Number(target.value) : null)}
              error={error}
            >
              <option value="">Never</option>
              {timesFor(saved).map((time) => (
                <option key={time} value={time}>
                  {timeOf(time)} without visitors
                </option>
              ))}
            </Select>
            <Problem error={error} fields={['after_minutes']} />
            {mayChange && (
              <Button type="submit" className="self-start" disabled={pending || minutes === saved}>
                Save
              </Button>
            )}
          </fieldset>
        </form>
      )}
      {question}
    </section>
  )
}

function State({ sleep }: { sleep: Sleep }) {
  if (sleep.asleep) return <Status look="asleep">Asleep</Status>
  if (sleep.after_minutes && !sleep.cannot) return <Status look="live">Sleeps when quiet</Status>
  return <Status look="asleep">Off</Status>
}

const facts: [LucideIcon, string, string][] = [
  [
    Hourglass,
    'The first visitor waits',
    'They see a short page until the app has started. What a form or a program sends waits with them. If the app needs more than 30 seconds, they are asked to send it again.',
  ],
  [
    Clock,
    'Nothing runs meanwhile',
    'An app that sleeps does no work in the background. Keep it awake if it sends mails or cleans up by itself. An app with scheduled jobs, open ports or several copies cannot sleep.',
  ],
  [
    Activity,
    'What counts as a visit',
    'Every request that reaches the app, and every connection that stays open. Podnest’s own uptime check does not count and sends no alert while the app sleeps. A checker outside of Podnest does count.',
  ],
  [
    Network,
    'Other apps do not wake it',
    'Another app that calls it directly inside the project gets no answer while it sleeps. Let it call the public address instead.',
  ],
]

function Facts() {
  return (
    <section
      aria-label="Good to know"
      className="divide-y divide-line rounded-lg border border-line bg-panel"
    >
      {facts.map(([Icon, title, text]) => (
        <div key={title} className="flex gap-3 px-5 py-4">
          <Icon size={16} aria-hidden="true" className="mt-0.5 shrink-0 text-muted" />
          <div>
            <h3 className="font-medium">{title}</h3>
            <p className="text-muted">{text}</p>
          </div>
        </div>
      ))}
    </section>
  )
}
