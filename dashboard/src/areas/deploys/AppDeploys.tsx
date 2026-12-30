import { useQueryClient } from '@tanstack/react-query'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Panel, Problem } from '../../ui'
import { refresh, useCanOn } from './data'
import { DeployList, useStartDeploy } from './parts'

/** The tab with the deploys of one app. */
export default function AppDeploys({ app }: { app: Service }) {
  const can = useCanOn(app)
  const start = useStartDeploy()
  return (
    <div className="flex flex-col gap-4">
      {app.auto_deploy_paused_at && <Paused app={app} may={can('deploys.rollback')} />}
      {can('deploys.create') && (
        <div className="flex flex-wrap items-center gap-3">
          <Button
            disabled={!app.source || start.isPending}
            onClick={() => start.mutate({ params: { path: { id: app.id } }, body: {} })}
          >
            Deploy now
          </Button>
          {!app.source && (
            <p className="text-muted">Choose first where the code of this app comes from.</p>
          )}
        </div>
      )}
      <Problem error={start.error} />
      <DeployList serviceId={app.id} />
    </div>
  )
}

/** After someone went back to an earlier deploy. */
function Paused({ app, may }: { app: Service; may: boolean }) {
  const queries = useQueryClient()
  const resume = api.useMutation('post', '/services/{id}/resume', {
    onSuccess: () => refresh(queries),
  })
  const go = (publish_newest: boolean) =>
    resume.mutate({ params: { path: { id: app.id } }, body: { publish_newest } })
  return (
    <Panel>
      <div className="flex flex-col gap-3">
        <div>
          <p className="font-medium">Automatic deploys are paused</p>
          <p className="text-muted">
            Someone went back to an earlier deploy. New ones are still built, but visitors do not
            see them until automatic deploys go on.
          </p>
        </div>
        {may && (
          <div className="flex flex-wrap gap-2">
            <Button disabled={resume.isPending} onClick={() => go(true)}>
              Resume and publish the newest
            </Button>
            <Button look="plain" disabled={resume.isPending} onClick={() => go(false)}>
              Resume with the next push
            </Button>
          </div>
        )}
        <Problem error={resume.error} />
      </div>
    </Panel>
  )
}
