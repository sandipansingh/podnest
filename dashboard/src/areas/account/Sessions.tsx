import { useQuery } from '@tanstack/react-query'
import { Monitor, Smartphone } from 'lucide-react'
import { api, client } from '../../api/client'
import type { Session } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Status } from '../../ui/Status'
import { Table } from '../../ui/Table'
import { closeUndo } from '../../ui/undo'
import { readAll, useRefresh } from '../projects/data'
import { Face, Named, Section, When } from '../teams/parts'
import { deviceOf } from './device'

export function Sessions() {
  const sessions = useQuery({
    queryKey: ['get', '/me/sessions', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit: 100, after }
        const { data } = await client.GET('/me/sessions', { params: { query } })
        return data!
      }),
  })
  return (
    <Section title="Where you are signed in">
      <Load query={sessions}>
        {(items) => (
          <Table
            label="Where you are signed in"
            rows={items}
            id={(session) => session.id}
            empty="You are not signed in anywhere."
            columns={[
              {
                title: 'Device',
                cell: (session) => {
                  const device = deviceOf(session.user_agent)
                  const Icon = /iPhone|iPad|Android/.test(device) ? Smartphone : Monitor
                  return <Named icon={<Face icon={Icon} />}>{device}</Named>
                },
              },
              {
                title: 'Address',
                wideOnly: true,
                cell: ({ ip }) => <span className="font-mono text-muted">{ip}</span>,
              },
              {
                title: 'Last used',
                cell: ({ current, last_seen_at }) =>
                  current ? (
                    <Status look="live">This browser</Status>
                  ) : (
                    <span className="text-muted">
                      <When at={last_seen_at} />
                    </span>
                  ),
              },
            ]}
            actions={(session) => <End session={session} />}
          />
        )}
      </Load>
    </Section>
  )
}

function End({ session }: { session: Session }) {
  const { id, ip, current } = session
  const refresh = useRefresh()
  const end = api.useMutation('delete', '/me/sessions/{id}', {
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  if (current) return null
  return (
    <>
      <Problem error={end.error} />
      <Button
        look="warn-soft"
        aria-label={`Sign out ${deviceOf(session.user_agent)}${ip ? ` at ${ip}` : ''}`}
        disabled={end.isPending}
        onClick={() => end.mutate({ params: { path: { id } } })}
      >
        Sign out
      </Button>
    </>
  )
}
