import { useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { LogTarget, Project, Service } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { type Look, Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { Window } from '../../ui/Window'
import { offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useConnections } from '../connections/data'
import { statusOf } from '../connections/form'

type Props = { app: Service; project: Project }

/** Where the log of this app is copied to. */
export function AppTargets({ app, project }: Props) {
  const chosen = api.useQuery(
    'get',
    '/services/{id}/log-targets',
    { params: { path: { id: app.id } } },
    // The state changes when lines are sent.
    { refetchInterval: 30_000 },
  )
  const [changing, setChanging] = useState(false)
  const can = useCan()
  const place = {
    team_id: project.team_id,
    project_id: project.id,
    environment_id: app.environment_id,
  }
  const mayChange = can('services.update', place) && can('logs.read', place)
  return (
    <Section
      title="Copied to"
      actions={
        mayChange &&
        chosen.data && (
          <Button look="plain" onClick={() => setChanging(true)}>
            Choose log services
          </Button>
        )
      }
    >
      <Load query={chosen}>
        {({ items }) => (
          <>
            {items.length === 0 ? (
              <Empty>Nowhere. The log stays on your server.</Empty>
            ) : (
              <List>
                {items.map((target) => {
                  const { text } = statusOf(target.status)
                  return (
                    <Row key={target.connection_id} title={target.name}>
                      <Status look={LOOKS[target.status] ?? 'failed'}>{text}</Status>
                    </Row>
                  )
                })}
              </List>
            )}
            {changing && (
              <Window
                title={`Where the log of ${app.name} is copied to`}
                close={() => setChanging(false)}
              >
                <Choose
                  app={app}
                  teamId={project.team_id}
                  chosen={items}
                  close={() => setChanging(false)}
                />
              </Window>
            )}
          </>
        )}
      </Load>
    </Section>
  )
}

const LOOKS: Record<string, Look> = { ok: 'live', unchecked: 'asleep' }

/** The server allows no more, because each one gets all lines. */
const MOST = 5

type ChooseProps = { app: Service; teamId: string; chosen: LogTarget[]; close: () => void }

function Choose({ app, teamId, chosen, close }: ChooseProps) {
  const queries = useQueryClient()
  const connections = useConnections()
  const [ids, setIds] = useState(() => chosen.map((one) => one.connection_id))
  const save = api.useMutation('put', '/services/{id}/log-targets', {
    onSuccess: async (answer) => {
      offerUndo(`The log services of ${app.name} were changed.`, answer)
      await queries.invalidateQueries({ queryKey: ['get', '/services/{id}/log-targets'] })
      close()
    },
  })
  return (
    <Load query={connections}>
      {(all) => {
        const own = all.filter((one) => one.kind === 'logs' && one.team_id === teamId)
        if (own.length === 0) {
          return (
            <p>
              There is no log service yet.{' '}
              <Link to="/connections" className="underline">
                Add one under Connections
              </Link>
            </p>
          )
        }
        return (
          <form
            className="flex flex-col gap-3"
            onSubmit={(event) => {
              event.preventDefault()
              save.mutate({
                params: { path: { id: app.id } },
                body: { connection_ids: own.map((one) => one.id).filter((id) => ids.includes(id)) },
              })
            }}
          >
            <p>
              Everything that {app.name} writes to its log from now on is also sent to these places,
              including data of visitors if the app writes it.
            </p>
            {own.map((target) => (
              <Check
                key={target.id}
                label={target.name}
                checked={ids.includes(target.id)}
                disabled={!ids.includes(target.id) && ids.length >= MOST}
                onChange={() =>
                  setIds(
                    ids.includes(target.id)
                      ? ids.filter((id) => id !== target.id)
                      : [...ids, target.id],
                  )
                }
              />
            ))}
            {ids.length >= MOST && <p className="text-muted">{MOST} places at most.</p>}
            <Problem error={save.error} />
            <div className="flex justify-end gap-2">
              <Button look="plain" onClick={close}>
                Cancel
              </Button>
              <Button type="submit" disabled={save.isPending}>
                Save
              </Button>
            </div>
          </form>
        )
      }}
    </Load>
  )
}
