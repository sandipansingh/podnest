import { ListOrdered, type LucideIcon, ShieldCheck, Sunrise, Timer } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { AppSleep, Project, Service, SleepsWhenLow } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { nounOf } from '../projects/noun'

type Props = { app: Service; project: Project }

/** Whether an app sleeps when its server runs out of memory, so that others stay on. */
export default function Importance({ app, project }: Props) {
  const params = { path: { id: app.id } }
  const query = api.useQuery('get', '/services/{id}/importance', { params })
  const sleep = api.useQuery(
    'get',
    '/services/{id}/sleep',
    { params },
    // It falls asleep and wakes up by itself.
    { refetchInterval: query.data?.place ? 10_000 : false },
  )
  return (
    <Load query={query}>
      {({ place }) => (
        <Load query={sleep}>
          {(state) => (
            <div className="grid grid-cols-1 items-start gap-6 lg:grid-cols-2">
              {/* A new value from the server, for example after an undo, starts the form again. */}
              <Choice
                key={place}
                app={app}
                project={project}
                saved={place ?? null}
                sleep={state}
              />
              <Facts />
            </div>
          )}
        </Load>
      )}
    </Load>
  )
}

type Place = SleepsWhenLow | null

const choices: [Place, string, string][] = [
  [null, 'Stays on', 'Podnest never stops it because of memory.'],
  ['last', 'Sleeps if that is not enough', 'Only after the apps that sleep first.'],
  ['first', 'Sleeps first', 'For what can wait, such as a test or a demo.'],
]

function Choice({ app, project, saved, sleep }: Props & { saved: Place; sleep: AppSleep }) {
  const refresh = useRefresh()
  const [place, setPlace] = useState(saved)
  const mayChange = useCan()('services.update', {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  })
  const { ask, pending, error, question } = useAskFirst({
    title: `Let ${app.name} sleep when memory is low?`,
    action: 'Let it sleep',
    send: async (wanted: Place, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      const body = { place: wanted }
      return (await client.PUT('/services/{id}/importance', { params, body })).data
    },
    done: async (answer) => {
      const text = place ? 'may sleep when memory is low.' : 'stays on when memory is low.'
      offerUndo(`${app.name} ${text}`, answer)
      await refresh()
    },
  })
  // One that was chosen before the reason came can still be kept on.
  const cannot = sleep.cannot && saved === null
  return (
    <section
      aria-labelledby="importance-title"
      className="flex flex-col gap-4 rounded-lg border border-line bg-raised p-5 shadow-card"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="importance-title" className="text-base font-semibold">
          When the server runs out of memory
        </h2>
        {sleep.asleep && <Status look="asleep">Asleep</Status>}
      </div>
      <p className="text-muted">
        Choose what can wait, so that what matters most stays on. Without a choice, no app ever
        sleeps because of memory.
      </p>
      {sleep.cannot && (
        <p>
          This {nounOf(app)} cannot sleep. {sleep.cannot}
        </p>
      )}
      {!cannot && (
        <form
          className="flex flex-col gap-4"
          onSubmit={(event) => {
            event.preventDefault()
            ask(place)
          }}
        >
          <fieldset disabled={!mayChange} className="flex min-w-0 flex-col gap-3">
            <legend className="sr-only">When the server runs out of memory</legend>
            {choices.map(([value, label, hint]) => (
              <Check
                key={label}
                type="radio"
                name="place"
                label={label}
                hint={hint}
                checked={place === value}
                onChange={() => setPlace(value)}
              />
            ))}
          </fieldset>
          <Problem error={error} />
          {mayChange && (
            <Button type="submit" className="self-start" disabled={pending || place === saved}>
              Save
            </Button>
          )}
        </form>
      )}
      {question}
    </section>
  )
}

const facts: [LucideIcon, string, string][] = [
  [
    Timer,
    'When it happens',
    'When less than a tenth of the memory is free for 3 minutes, and less than 1 GB. Then one app sleeps. If that is not enough, the next one follows 3 minutes later.',
  ],
  [
    ListOrdered,
    'Which one goes first',
    'Of the apps on the same server with the same choice, the one that nobody visited for the longest time. An app with an open request or connection stays on.',
  ],
  [
    Sunrise,
    'The next visitor wakes it up',
    'They wait until it has started, as with other apps that sleep. After that it stays on for at least 10 minutes. Your team gets a message, once a day at most.',
  ],
  [
    ShieldCheck,
    'What never sleeps',
    'Databases, Compose projects, apps without an address, and apps with scheduled jobs, open ports or several copies.',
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
