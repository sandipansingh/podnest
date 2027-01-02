import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { AppSettings, Project, Service } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { useAskFirst } from './AskFirst'
import { useRefresh } from './data'
import { reachOf } from './Reach'

/**
 * Whether an app runs in the server's own network. Most people never see it: only those who may
 * switch it on, or whose app has it.
 */
export function HostNetwork({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const params = { path: { id: app.id } }
  const network = api.useQuery('get', '/services/{id}/host-network', { params })
  const mayGive = can('servers.host_network')
  // Only people of the first team see these, and only its apps can have it.
  const settings = api.useQuery('get', '/settings', {}, { enabled: mayGive, retry: false })
  const mayEdit = can('services.update', { ...app, team_id: project.team_id })
  if (!network.data?.on && !(mayGive && mayEdit && settings.isSuccess)) return null
  return (
    <Section
      title="The server's own network"
      about="Also called host network. Only for an app that has to find devices in your network or needs very many ports, such as Home Assistant."
    >
      <Panel>
        <Load query={network}>
          {({ on }) => <Switch app={app} on={on} mayEdit={mayEdit} mayGive={mayGive} />}
        </Load>
      </Panel>
    </Section>
  )
}

type Props = { app: Service; on: boolean; mayEdit: boolean; mayGive: boolean }

function Switch({ app, on, mayEdit, mayGive }: Props) {
  const refresh = useRefresh()
  const { ask, pending, error, question } = useAskFirst({
    title: on
      ? 'Take the app out of the server’s network?'
      : 'Let the app use the server’s network?',
    action: on ? 'Switch off' : 'Switch on',
    send: async (wanted: boolean, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      const body = { on: wanted }
      return (await client.PUT('/services/{id}/host-network', { params, body })).data
    },
    done: async (answer) => {
      offerUndo(on ? 'Switched off. The app restarts.' : 'Saved. The next deploy uses it.', answer)
      await refresh()
    },
  })
  const fits = reachOf(app) === 'nobody' && (app.settings as Partial<AppSettings>).stop_first
  return (
    <div className="flex flex-col items-start gap-4">
      <p>
        {on
          ? 'On. The app opens its ports on the server itself, and reaches everything that the server reaches.'
          : 'Off. The app is in the network of its environment, apart from the server and other projects.'}
      </p>
      {!on && !fits && (
        <p className="text-muted">
          First change two settings above: set “Who can open it” to “Nobody, it works in the
          background”, and switch on “Stop the old version first”.
        </p>
      )}
      <Problem error={error} />
      {mayEdit && (on || mayGive) && (
        <Button look="plain" disabled={pending || !(on || fits)} onClick={() => ask(!on)}>
          {on ? 'Switch off' : 'Switch on'}
        </Button>
      )}
      {question}
    </div>
  )
}
