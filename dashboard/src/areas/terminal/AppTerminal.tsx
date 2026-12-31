import { RefreshCw, SquareTerminal } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Container, Project, Service } from '../../api/schema'
import { Button, Empty, Load } from '../../ui'
import { Select } from '../../ui/fields'
import { Frame, Middle } from './Frame'
import { keep, keptOf, newName, type Kept } from './kept'
import { Shell } from './Shell'
import { nextOf, nounOf } from '../projects/noun'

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
          key={app.id}
          serviceId={app.id}
          appName={app.name}
          noun={nounOf(app)}
          next={nextOf(app)}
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
  next: string
  containers: Container[]
  refresh: () => void
}

function Choice({ serviceId, appName, noun, next, containers, refresh }: ChoiceProps) {
  const [chosen, setChosen] = useState('')
  const [open, setOpen] = useState<(Kept & { again: boolean }) | undefined>(() => {
    const kept = keptOf(serviceId)
    return kept && { ...kept, again: true }
  })
  const [error, setError] = useState<Error>()

  if (open) {
    const end = (reason?: Error) => {
      keep(serviceId)
      setOpen(undefined)
      setError(reason)
      refresh()
    }
    const path = `/services/${encodeURIComponent(serviceId)}/terminal`
    return (
      <Shell
        path={path}
        container={open.container}
        title={open.container}
        name={open.name}
        again={open.again}
        onTyped={() => keep(serviceId, { name: open.name, container: open.container })}
        end={end}
      />
    )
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
      <Middle title={`Run commands in the live ${noun}`} error={error}>
        <p className="text-muted">
          Changes to files outside its volumes are lost with the next {next}. The history shows that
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
            setOpen({ name: newName(), container: container.name, again: false })
          }}
        >
          <SquareTerminal size={16} />
          Open terminal
        </Button>
      </Middle>
    </Frame>
  )
}
