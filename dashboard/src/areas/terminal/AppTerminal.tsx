import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Container, Project, Service } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Select } from '../../ui/fields'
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

type ChoiceProps = { serviceId: string; noun: string; containers: Container[]; refresh: () => void }

function Choice({ serviceId, noun, containers, refresh }: ChoiceProps) {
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
      <div className="flex flex-col items-start gap-3">
        <Empty>This {noun} is not running, so there is nothing to open a terminal in.</Empty>
        <Problem error={error} />
        <Button look="plain" onClick={refresh}>
          Look again
        </Button>
      </div>
    )
  }
  return (
    <div className="flex flex-col items-start gap-4">
      {containers.length > 1 && (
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
      )}
      <p className="text-muted">
        Commands run inside the live app. Changes to files outside its volumes are lost with the
        next deploy. The history shows that you opened a terminal, but not what you do in it.
      </p>
      <Problem error={error} />
      <Button
        onClick={() => {
          setError(undefined)
          setOpen(container.name)
        }}
      >
        Open terminal
      </Button>
    </div>
  )
}
