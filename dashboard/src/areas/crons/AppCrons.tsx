import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import type { Project, Service } from '../../api/schema'
import { Commands } from '../commands/Commands'
import { Crons } from './Crons'

/** The scheduled jobs of an app or a Compose project, inside its page. */
export default function AppCrons({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const place = {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  }

  return (
    <div className="flex flex-col gap-8">
      <Crons
        at={{ crons: '/services/{id}/crons', id: app.id, kind: app.kind }}
        mayChange={can('services.update', place)}
        maySeeRuns={can('logs.read', place)}
      />
      {app.kind === 'app' && can('services.terminal', place) && <Commands app={app} />}
      {can('servers.run') && (
        <section className="flex flex-col gap-3">
          <h2 className="font-medium">Commands on the server itself</h2>
          <p>
            <Link
              to="/servers/$serverId/$tab"
              params={{ serverId: app.server_id, tab: 'scheduled-jobs' }}
              className="underline"
            >
              Scheduled jobs of the server
            </Link>
          </p>
        </section>
      )}
    </div>
  )
}
