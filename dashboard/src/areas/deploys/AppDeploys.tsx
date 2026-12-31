import { CirclePause } from 'lucide-react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { useRefresh } from '../projects/data'
import { DeployList } from './parts'

/** The tab with the deploys of one app. The page around it has the button to deploy. */
export default function AppDeploys({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const place = { ...app, team_id: project.team_id }
  return (
    <div className="flex flex-col gap-6">
      {app.auto_deploy_paused_at && <Paused app={app} may={can('deploys.rollback', place)} />}
      <DeployList serviceId={app.id} />
    </div>
  )
}

/** After someone went back to an earlier deploy. */
function Paused({ app, may }: { app: Service; may: boolean }) {
  const refresh = useRefresh()
  const resume = api.useMutation('post', '/services/{id}/resume', {
    onSuccess: refresh,
  })
  const go = (publish_newest: boolean) =>
    resume.mutate({ params: { path: { id: app.id } }, body: { publish_newest } })
  return (
    <div className="flex flex-col gap-3 rounded-lg border border-line bg-raised p-5 shadow-card">
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
        <div className="min-w-0 flex-1 basis-80">
          <p className="flex items-center gap-2 font-medium">
            <CirclePause size={16} className="text-muted" />
            Automatic deploys are paused
          </p>
          <p className="text-muted">
            Someone went back to an earlier deploy. New ones are still built, but visitors do not
            see them until automatic deploys go on.
          </p>
        </div>
        {may && (
          <div className="flex flex-wrap gap-2">
            <Button look="go-soft" disabled={resume.isPending} onClick={() => go(true)}>
              Resume and publish the newest
            </Button>
            <Button look="quiet" disabled={resume.isPending} onClick={() => go(false)}>
              Resume with the next push
            </Button>
          </div>
        )}
      </div>
      <Problem error={resume.error} />
    </div>
  )
}
