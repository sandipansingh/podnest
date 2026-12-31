import { useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { LogTarget, Project, Service } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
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
    <section aria-labelledby="log-targets" className="flex flex-col items-start gap-3">
      <h2 id="log-targets" className="font-medium">
        Copied to
      </h2>
      <Load query={chosen}>
        {({ items }) =>
          changing ? (
            <Choose
              app={app}
              teamId={project.team_id}
              chosen={items}
              close={() => setChanging(false)}
            />
          ) : (
            <>
              {items.length === 0 ? (
                <p className="text-muted">Nowhere. The log stays on your server.</p>
              ) : (
                <ul>
                  {items.map((target) => (
                    <li key={target.connection_id} className="flex flex-wrap gap-x-3">
                      <span className="break-words">{target.name}</span>
                      <Status status={target.status} />
                    </li>
                  ))}
                </ul>
              )}
              {mayChange && (
                <Button look="plain" onClick={() => setChanging(true)}>
                  Choose log services
                </Button>
              )}
            </>
          )
        }
      </Load>
    </section>
  )
}

function Status({ status }: { status: string }) {
  const { text, look } = statusOf(status)
  return <span className={look}>{text}</span>
}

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
            <div className="flex gap-2">
              <Button type="submit" disabled={save.isPending}>
                Save
              </Button>
              <Button look="plain" onClick={close}>
                Cancel
              </Button>
            </div>
          </form>
        )
      }}
    </Load>
  )
}
