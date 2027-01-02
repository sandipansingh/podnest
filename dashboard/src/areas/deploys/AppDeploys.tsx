import { CirclePause } from 'lucide-react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { DeployTimes } from '../deploy-times/DeployTimes'
import { Held } from '../deploy-waits/Held'
import { useRefresh } from '../projects/data'
import { hasCommits } from './commit'
import { CommitDeploy } from './CommitDeploy'
import { NewFiles } from './NewFiles'
import { DeployList } from './parts'

/** The tab with the deploys of one app. The page around it has the button to deploy. */
export default function AppDeploys({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const place = { ...app, team_id: project.team_id }
  return (
    <div className="flex flex-col gap-6">
      {app.auto_deploy_paused_at && <Paused app={app} may={can('deploys.rollback', place)} />}
      <Held app={app} project={project} />
      {app.source?.kind === 'upload' && can('deploys.create', place) && <NewFiles app={app} />}
      <DeployTimes app={app} project={project} />
      {hasCommits(app) && can('deploys.create', place) && <CommitDeploy app={app} />}
      <DeployList serviceId={app.id} />
    </div>
  )
}

function whyPaused({ auto_deploy_paused_why, live_deploy_id }: Service): string {
  if (auto_deploy_paused_why !== 'from_the_start') {
    return 'Someone went back to an earlier deploy. New ones are still built, but visitors do not see them until automatic deploys go on.'
  }
  const imported = 'This was imported from a place where a push did not deploy it.'
  return live_deploy_id
    ? `${imported} New versions are built, but visitors do not see them until automatic deploys go on.`
    : `${imported} A push only builds a new version. The first one goes live when you press Deploy, and later ones wait until automatic deploys go on.`
}

/** After someone went back to an earlier deploy, or from the start for an imported app. */
export function Paused({ app, may }: { app: Service; may: boolean }) {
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
          <p className="text-muted">{whyPaused(app)}</p>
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
