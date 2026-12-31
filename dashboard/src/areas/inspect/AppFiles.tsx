import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service, Volume } from '../../api/schema'
import { Empty, Load } from '../../ui'
import { Select } from '../../ui/fields'
import { Folder } from './Folder'
import { nounOf } from '../projects/noun'

/** The files in the volumes of one app, inside the app's page. */
export default function AppFiles({ app, project }: { app: Service; project: Project }) {
  const volumes = api.useQuery('get', '/services/{id}/volumes', {
    params: { path: { id: app.id } },
  })
  const can = useCan()
  const place = {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  }
  return (
    <Load query={volumes}>
      {({ items }) => {
        // The others are folders of the server itself, which stay closed.
        const own = items.filter(({ kind }) => kind === 'volume')
        return own.length === 0 ? (
          <Empty>
            This {nounOf(app)} has no volume. Files that it writes elsewhere are lost with the next
            deploy, so they are not shown here.
          </Empty>
        ) : (
          <Volumes
            app={app}
            volumes={own}
            mayChange={can('volumes.update', place)}
            mayDelete={can('volumes.delete', place)}
          />
        )
      }}
    </Load>
  )
}

type Rights = { mayChange: boolean; mayDelete: boolean }

function Volumes({ app, volumes, ...rights }: { app: Service; volumes: Volume[] } & Rights) {
  const [chosen, setChosen] = useState('')
  const volume = volumes.find(({ id }) => id === chosen) ?? volumes[0]
  if (!volume) return null
  return (
    <div className="flex flex-col gap-6">
      {volumes.length > 1 && (
        <Select label="Volume" value={volume.id} onChange={(e) => setChosen(e.target.value)}>
          {volumes.map(({ id, name, mount_path }) => (
            <option key={id} value={id}>
              {name} ({mount_path})
            </option>
          ))}
        </Select>
      )}
      {app.kind === 'compose' && volume.name === 'project files' && (
        <p className="text-muted">
          These are the files next to the Compose file. The next deploy writes them again, so
          changes here do not last.
        </p>
      )}
      <Folder key={volume.id} serviceId={app.id} volume={volume} {...rights} />
    </div>
  )
}
