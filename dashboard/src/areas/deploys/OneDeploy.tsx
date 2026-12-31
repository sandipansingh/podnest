import { Link, useParams } from '@tanstack/react-router'
import { useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Deploy, Project, Service } from '../../api/schema'
import { Button, Load, Panel, Problem, Screen } from '../../ui'
import { LiveLog } from '../logs/LiveLog'
import { useRefresh } from '../projects/data'
import { Trail } from '../projects/tabs'
import { useDeploy, useService } from './data'
import { GoBack } from './GoBack'
import { Facts, Status, useStartDeploy } from './parts'
import { isRunning, stepsOf, summaryOf } from './words'

export default function OneDeploy() {
  const { deployId = '' } = useParams({ strict: false }) as { deployId?: string }
  // A new deploy starts with a fresh page: nothing asked, nothing scrolled.
  return <Page key={deployId} id={deployId} />
}

function Page({ id }: { id: string }) {
  const [askedBack, setAskedBack] = useState<number>()
  const [withDatabase, setWithDatabase] = useState(false)
  const query = useDeploy(id, askedBack !== undefined)
  const goingBack = askedBack !== undefined && query.data?.live === false
  const service = useService(query.data?.service_id, goingBack)
  const app = service.data
  const project = api.useQuery(
    'get',
    '/projects/{id}',
    { params: { path: { id: app?.project_id ?? '' } } },
    { enabled: Boolean(app) },
  )
  const inside = project.data
  const up = app && `/projects/${app.project_id}`
  return (
    <div>
      {app && inside && (
        <Trail
          steps={[
            { to: '/projects', title: 'Projects' },
            { to: `${up}`, title: inside.name },
            {
              to: isTemplate(app)
                ? `/templates/installed/${app.id}/deploys`
                : `${up}/apps/${app.id}/deploys`,
              title: app.name,
            },
          ]}
        />
      )}
      <Screen title={query.data && app ? `${app.name}, deploy ${query.data.number}` : 'Deploy'}>
        <Load query={query}>
          {(deploy) => (
            <>
              <div className="flex flex-wrap items-start justify-between gap-4">
                <div className="flex min-w-0 flex-col gap-1">
                  <div className="flex items-start gap-3">
                    <Status deploy={deploy} announce />
                    <p className="font-medium wrap-anywhere">{summaryOf(deploy)}</p>
                  </div>
                  <Facts deploy={deploy} />
                </div>
                {app && inside && (
                  <Actions
                    deploy={deploy}
                    service={app}
                    project={inside}
                    goingBack={goingBack}
                    onBack={(database) => {
                      setWithDatabase(database)
                      setAskedBack(Date.now())
                    }}
                  />
                )}
              </div>
              {deploy.reason && (
                <p
                  className={`rounded-sm px-3 py-2 wrap-anywhere whitespace-pre-wrap ${
                    deploy.state === 'failed'
                      ? 'bg-failed-bg text-failed'
                      : 'bg-asleep-bg text-asleep'
                  }`}
                >
                  {deploy.reason}
                </p>
              )}
              {goingBack && <GoingBack key={askedBack} withDatabase={withDatabase} />}
              <Steps deploy={deploy} />
              {!deploy.live && !goingBack && <LiveNow id={app?.live_deploy_id} />}
              <section
                aria-labelledby="build-log"
                className="contain-inline-size flex flex-col gap-3"
              >
                <h2 id="build-log" className="font-medium">
                  Build log
                </h2>
                <Log deploy={deploy} name={app?.slug ?? 'deploy'} goingBack={goingBack} />
              </section>
            </>
          )}
        </Load>
      </Screen>
    </div>
  )
}

/** Its own page has the update. An old version could not read data that a newer one has changed. */
const isTemplate = (service: Service) => service.kind === 'template'

function Actions(props: {
  deploy: Deploy
  service: Service
  project: Project
  goingBack: boolean
  onBack: (withDatabase: boolean) => void
}) {
  const { deploy, service, project } = props
  const refresh = useRefresh()
  const can = useCan()
  const place = { ...service, team_id: project.team_id }
  const [asking, setAsking] = useState(false)
  const path = { params: { path: { id: deploy.id } } }
  const again = useStartDeploy()
  const stop = api.useMutation('post', '/deploys/{id}/cancel', {
    // Also if it was refused, because then the deploy is already over.
    onSettled: refresh,
  })
  return (
    <div className="flex flex-col items-end gap-2">
      <div className="flex flex-wrap gap-2">
        {!isTemplate(service) &&
          deploy.state === 'ready' &&
          !deploy.live &&
          can('deploys.rollback', place) && (
            <Button onClick={() => setAsking(true)}>Go back to this deploy</Button>
          )}
        {isRunning(deploy) && can('deploys.create', place) && (
          <Button look="plain" disabled={stop.isPending} onClick={() => stop.mutate(path)}>
            Stop
          </Button>
        )}
        {!isTemplate(service) && !isRunning(deploy) && can('deploys.create', place) && (
          <Button
            look="plain"
            disabled={again.isPending}
            onClick={() =>
              again.mutate({
                params: { path: { id: service.id } },
                body: { commit_sha: deploy.commit_sha ?? null },
              })
            }
          >
            Deploy again
          </Button>
        )}
      </div>
      <Problem error={stop.error ?? again.error} />
      {asking && (
        <GoBack
          deploy={deploy}
          service={service}
          project={project}
          onBack={props.onBack}
          close={() => setAsking(false)}
        />
      )}
    </div>
  )
}

/** A bit longer than an app gets to answer. A database can take much longer. */
const LATE_MS = 90_000
const LATE_WITH_DATABASE_MS = 15 * 60_000

const SOON =
  'It starts and must answer first. If it cannot, the reason is at the end of the log below. Until it is live, visitors see what they saw before.'
const LATE =
  'It probably could not start. The reason is then at the end of the log below. Until it is live, visitors see what they saw before.'
const WITH_DATABASE =
  'The data that is there now is saved, and then the database goes back. The app is offline until that is done. If something fails, the newer version goes on with its own data. The reason is at the end of the log below, and also what to do if the data could not be put back.'

/** The API does not tell whether going back failed, so after a while it says where to look. */
function GoingBack({ withDatabase }: { withDatabase: boolean }) {
  const [late, setLate] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setLate(true), withDatabase ? LATE_WITH_DATABASE_MS : LATE_MS)
    return () => clearTimeout(timer)
  }, [withDatabase])
  return (
    <Panel>
      <p className="font-medium">
        {late ? 'This deploy is still not live' : 'Going back to this deploy'}
      </p>
      <p className="text-muted">{withDatabase ? WITH_DATABASE : late ? LATE : SOON}</p>
    </Panel>
  )
}

const READ_AGAIN_MS = 10_000

function Log(props: { deploy: Deploy; name: string; goingBack: boolean }) {
  const { deploy, name, goingBack } = props
  const [round, setRound] = useState(0)
  // The log of a finished build is complete, but why going back failed is added to it.
  useEffect(() => {
    if (!goingBack) return undefined
    const timer = setInterval(() => setRound((now) => now + 1), READ_AGAIN_MS)
    return () => clearInterval(timer)
  }, [goingBack])
  return <LiveLog key={round} of={{ deploy: deploy.id }} name={`${name}-deploy-${deploy.number}`} />
}

function Steps({ deploy }: { deploy: Deploy }) {
  const steps = isRunning(deploy) ? stepsOf(deploy) : undefined
  if (!steps) return null
  const words = { done: 'done', now: 'now', next: 'to come' }
  return (
    <ol className="flex flex-wrap gap-x-6 gap-y-1">
      {steps.map(({ title, place }) => (
        <li
          key={title}
          aria-current={place === 'now' ? 'step' : undefined}
          className={place === 'now' ? 'text-building' : 'text-muted'}
        >
          {title} <span className="text-muted">({words[place]})</span>
        </li>
      ))}
    </ol>
  )
}

/** Tells apart "this one failed" and "the site is down". */
function LiveNow({ id }: { id: string | null | undefined }) {
  const live = api.useQuery(
    'get',
    '/deploys/{id}',
    { params: { path: { id: id ?? '' } } },
    { enabled: Boolean(id) },
  )
  if (!live.data) return null
  return (
    <p className="text-muted">
      Visitors see{' '}
      <Link
        to="/deploys/$deployId"
        params={{ deployId: live.data.id }}
        className="text-text underline"
      >
        deploy {live.data.number}
      </Link>
      .
    </p>
  )
}
