import { RefreshCw, SquareTerminal } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Container, Project, Service } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Select } from '../../ui/fields'
import { Frame } from './Frame'
import { Shell } from './Shell'
import { nounOf } from '../projects/noun'

/** A terminal in a container of one app, inside the app's page. */
export default function AppTerminal({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const containers = api.useQuery('get', '/services/{id}/containers', {
    params: { path: { id: app.id } },
  })
  const place = {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  }
  if (!can('services.terminal', place)) {
    return <Empty>Your role does not allow you to open a terminal.</Empty>
  }
  return (
    <Load query={containers}>
      {({ items }) => (
        <Choice
          serviceId={app.id}
          appName={app.name}
          noun={nounOf(app)}
          containers={items
            .filter(({ running }) => running)
            // The newest first, which is the live one after a deploy.
            .toSorted((a, b) => b.created_at - a.created_at)}
          refresh={() => void containers.refetch()}
        />
      )}
    </Load>
  )
}

type ChoiceProps = {
  serviceId: string
  appName: string
  noun: string
  containers: Container[]
  refresh: () => void
}

function Choice({ serviceId, appName, noun, containers, refresh }: ChoiceProps) {
  const [chosen, setChosen] = useState('')
  const [open, setOpen] = useState<string>()
  const [error, setError] = useState<Error>()

  if (open) {
    const end = (reason?: Error) => {
      setOpen(undefined)
      setError(reason)
      refresh()
    }
    return <Shell serviceId={serviceId} container={open} end={end} />
  }
  const container = containers.find(({ name }) => name === chosen) ?? containers[0]
  if (!container) {
    return (
      <Frame title={appName}>
        <Middle title={`This ${noun} is not running`} error={error}>
          <p className="text-muted">
            There is nothing to open a terminal in. Deploy or start the {noun} first.
          </p>
          <Button look="plain" onClick={refresh}>
            <RefreshCw size={16} />
            Look again
          </Button>
        </Middle>
      </Frame>
    )
  }
  return (
    <Frame title={container.compose_name ?? container.name}>
      <Middle title="Run commands in the live app" error={error}>
        <p className="text-muted">
          Changes to files outside its volumes are lost with the next deploy. The history shows that
          you opened a terminal, but not what you do in it.
        </p>
        {containers.length > 1 && (
          <div className="w-full text-left">
            <Select
              label="Container"
              value={container.name}
              onChange={(event) => setChosen(event.target.value)}
            >
              {containers.map(({ name, compose_name, image }) => (
                <option key={name} value={name}>
                  {compose_name ?? name} ({image})
                </option>
              ))}
            </Select>
          </div>
        )}
        <Button
          look="plain"
          onClick={() => {
            setError(undefined)
            setOpen(container.name)
          }}
        >
          <SquareTerminal size={16} />
          Open terminal
        </Button>
      </Middle>
    </Frame>
  )
}

function Middle(props: { title: string; error?: Error; children: ReactNode }) {
  return (
    <div className="flex h-full flex-col items-center justify-center overflow-y-auto bg-dots p-5">
      <div className="flex w-full max-w-md flex-col items-center gap-4 rounded-lg border border-line bg-raised p-6 text-center shadow-card">
        <h2 className="text-base font-semibold">{props.title}</h2>
        {props.children}
        <Problem error={props.error} />
      </div>
    </div>
  )
}
