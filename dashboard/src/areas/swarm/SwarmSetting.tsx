import { useState } from 'react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { copiesOn, waitsFor } from './words'

/** In the settings of a Compose project. Shows nothing until this Podnest can do it. */
export default function SwarmSetting({ service, mayEdit }: { service: Service; mayEdit: boolean }) {
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const path = { id: service.id }
  const swarm = api.useQuery('get', '/services/{id}/swarm', { params: { path } })
  const set = api.useMutation('put', '/services/{id}/swarm', {
    onSuccess: async (answer) => {
      offerUndo('Saved. The next deploy does it.', answer)
      setAsking(false)
      await refresh()
    },
  })
  const now = swarm.data
  if (!now || (!now.available && !now.on && now.servers.length === 0)) return null
  const action = now.on ? 'Switch Docker Swarm off' : 'Switch Docker Swarm on'
  return (
    <List>
      <Row
        title="Docker Swarm"
        about={
          waitsFor(now) ??
          (now.on
            ? 'The project runs on all servers of your Docker Swarm. Cleaning a full disk leaves its versions alone.'
            : 'Runs the project on several servers. When one is lost, the others go on.')
        }
      >
        {mayEdit && (now.available || now.on) && (
          <Button look="plain" onClick={() => setAsking(true)}>
            {action}
          </Button>
        )}
      </Row>
      {now.servers.map((server) => (
        <Row key={server.id} title={server.name} about={copiesOn(server)} />
      ))}
      {asking && (
        <Confirm
          title={`${action} for ${service.name}?`}
          action={action}
          pending={set.isPending}
          error={set.error}
          onConfirm={() => set.mutate({ params: { path }, body: { on: !now.on } })}
          close={() => {
            set.reset()
            setAsking(false)
          }}
        >
          <p>The next deploy does it. The project is away for a moment then.</p>
          {!now.on && (
            <>
              <p>
                You need a Docker Swarm that you made yourself on servers in Podnest. What keeps
                data stays on this project&apos;s own server, and is away while that server is.
              </p>
              <p>
                Use only servers that you trust equally. Whoever controls one manager of the Swarm
                controls all its servers, and can read the env vars of every project there.
              </p>
              <p>
                Podnest&apos;s firewall then covers all stacks on that Swarm, also your others. They
                keep the internet, but no longer reach your private network.
              </p>
            </>
          )}
        </Confirm>
      )}
    </List>
  )
}
