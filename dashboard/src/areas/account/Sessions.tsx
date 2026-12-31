import { useQuery } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import type { Session } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { closeUndo } from '../../ui/undo'
import { readAll, useRefresh } from '../projects/data'
import { List, Section, time } from '../teams/parts'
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
          <List>
            {items.map((session) => (
              <Row key={session.id} session={session} />
            ))}
          </List>
        )}
      </Load>
    </Section>
  )
}

function Row({ session }: { session: Session }) {
  const { id, ip, current } = session
  const refresh = useRefresh()
  const end = api.useMutation('delete', '/me/sessions/{id}', {
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  const device = deviceOf(session.user_agent)
  return (
    <li className="flex flex-col gap-3 px-4 py-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="min-w-0 flex-1 basis-48">
          <p className="break-words">{device}</p>
          <p className="break-words text-muted">
            {ip && `${ip}, `}
            {current ? 'this browser' : `last used ${time(session.last_seen_at)}`}
          </p>
        </div>
        {!current && (
          <Button
            look="plain"
            aria-label={`Sign out ${device}${ip ? ` at ${ip}` : ''}`}
            disabled={end.isPending}
            onClick={() => end.mutate({ params: { path: { id } } })}
          >
            Sign out
          </Button>
        )}
      </div>
      <Problem error={end.error} />
    </li>
  )
}
