import { Activity, Gauge, HeartPulse, type LucideIcon, Moon } from 'lucide-react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { Project, SelfHeal as Heal, Service } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { When } from '../teams/parts'

type Props = { app: Service; project: Project }

/** Restarts an app that runs but no longer answers. */
export default function SelfHeal({ app, project }: Props) {
  const query = api.useQuery(
    'get',
    '/services/{id}/self-heal',
    { params: { path: { id: app.id } } },
    // It restarts by itself.
    { refetchInterval: ({ state }) => (state.data?.on ? 30_000 : false) },
  )
  return (
    <Load query={query}>
      {(heal) => (
        <div className="grid grid-cols-1 items-start gap-6 lg:grid-cols-2">
          <div className="flex min-w-0 flex-col gap-6">
            <Switch app={app} project={project} heal={heal} />
            {(heal.on || heal.restarts.length > 0) && <Restarts heal={heal} />}
          </div>
          <Facts heal={heal} />
        </div>
      )}
    </Load>
  )
}

function Switch({ app, project, heal }: Props & { heal: Heal }) {
  const refresh = useRefresh()
  const mayChange = useCan()('services.update', {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  })
  const { ask, pending, error, question } = useAskFirst({
    title: `Let Podnest restart ${app.name}?`,
    action: 'Switch on',
    send: async (on: boolean, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/self-heal', { params, body: { on } })).data
    },
    done: async (answer) => {
      const now = heal.on ? 'off' : 'on'
      offerUndo(`Self-repair of ${app.name} was switched ${now}.`, answer)
      await refresh()
    },
  })
  return (
    <section
      aria-labelledby="self-repair-title"
      className="flex flex-col items-start gap-4 rounded-lg border border-line bg-raised p-5 shadow-card"
    >
      <div className="flex w-full flex-wrap items-center justify-between gap-2">
        <h2 id="self-repair-title" className="text-base font-semibold">
          Restart it when it hangs
        </h2>
        <State heal={heal} />
      </div>
      <p className="text-muted">
        Podnest asks the app once a minute. If it runs but gives no answer three times in a row,
        Podnest restarts it and tells the team.
      </p>
      {heal.gave_up && (
        <p>
          Podnest has restarted this app as often as it may, so it leaves it alone until it answers
          again. Look at its logs, or deploy a repaired version.
        </p>
      )}
      {heal.cannot && <p>{heal.cannot}</p>}
      {mayChange && (heal.on || !heal.cannot) && (
        <Button
          look={heal.on ? 'warn-soft' : 'go'}
          disabled={pending}
          onClick={() => ask(!heal.on)}
        >
          Switch {heal.on ? 'off' : 'on'}
        </Button>
      )}
      <Problem error={error} />
      {question}
    </section>
  )
}

function State({ heal }: { heal: Heal }) {
  if (!heal.on) return <Status look="asleep">Off</Status>
  if (heal.cannot) return <Status look="asleep">Does nothing</Status>
  return heal.gave_up ? <Status look="failed">Gave up</Status> : <Status look="live">On</Status>
}

function Restarts({ heal }: { heal: Heal }) {
  return (
    <section
      aria-labelledby="restarts-title"
      className="rounded-lg border border-line bg-panel px-5 py-4"
    >
      <h2 id="restarts-title" className="font-medium">
        Restarts in the last 24 hours
      </h2>
      {heal.restarts.length === 0 ? (
        <p className="text-muted">None. The app did not need one.</p>
      ) : (
        <ul className="mt-2 divide-y divide-line">
          {heal.restarts.map((at) => (
            <li key={at} className="py-2">
              <When at={at} />
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}

function Facts({ heal }: { heal: Heal }) {
  const facts: [LucideIcon, string, string][] = [
    [
      HeartPulse,
      'Any answer counts',
      'Also an error page, because a restart does not bring back a database that is away. An app that has never answered since its deploy is left alone.',
    ],
    [
      Gauge,
      'It does not go on without end',
      `At most ${heal.most_in_an_hour} restarts in an hour and ${heal.most_in_a_day} in a day. If ${heal.most_in_an_hour} in a row do not help, Podnest stops and sends an alert.`,
    ],
    [
      Moon,
      'What it never touches',
      'An app that you stopped, and one that is just being deployed, moved or restored. Its volumes and files stay as they are.',
    ],
    [
      Activity,
      'Where it looks',
      'Podnest asks for the health path in the settings of the app, inside its network. Copies on other servers are not checked yet.',
    ],
  ]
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
