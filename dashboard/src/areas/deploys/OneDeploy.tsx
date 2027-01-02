import { Link, useParams } from '@tanstack/react-router'
import {
  Calendar,
  Eye,
  FileText,
  GitCommitHorizontal,
  type LucideIcon,
  Timer,
  UserRound,
  Zap,
} from 'lucide-react'
import { type ReactNode, useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Deploy, Project, Service } from '../../api/schema'
import { Button, buttonLook, Load, Problem, Screen } from '../../ui'
import { Facts } from '../../ui/Card'
import { StateIcon, StateLine } from '../../ui/State'
import { AppTile } from '../notes/AppTile'
import { BarActions, Trail } from '../../ui/Trail'
import { clean } from '../logs/clean'
import { LiveLog } from '../logs/LiveLog'
import { useRefresh } from '../projects/data'
import { VersionDockerfile } from '../projects/PastedDockerfile'
import { useMembers } from '../teams/data'
import { useDeploy, useService } from './data'
import { Paused } from './AppDeploys'
import { GoBack } from './GoBack'
import { Answer, Commit, grounds, Took, useStartDeploy, When } from './parts'
import {
  isHeld,
  isRunning,
  reasonOf,
  startedBy,
  statusOf,
  stepsOf,
  summaryOf,
  troubleOf,
  waitOf,
} from './words'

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
  const can = useCan()
  const up = app && `/projects/${app.project_id}`
  return (
    // As high as the window, so that the log gets what is left.
    <div className="flex min-h-[calc(100dvh-6.5rem)] flex-col *:grow max-md:min-h-[calc(100dvh-5.5rem)]">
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
      <Screen
        title={query.data ? `Deploy ${query.data.number}` : 'Deploy'}
        icon={
          app && (
            <span className="self-start">
              <AppTile id={app.id} size="large" of={[app.source?.kind, app.kind]} />
            </span>
          )
        }
        about={query.data && summaryOf(query.data)}
      >
        <Load query={query}>
          {(deploy) => (
            <>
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
              <Strip deploy={deploy} liveId={app?.live_deploy_id} team={inside?.team_id} />
              {app && inside && !goingBack && isHeld(deploy, app) && (
                <Paused
                  app={app}
                  may={can('deploys.rollback', { ...app, team_id: inside.team_id })}
                />
              )}
              {goingBack ? (
                <GoingBack key={askedBack} withDatabase={withDatabase} />
              ) : (
                <Progress deploy={deploy} />
              )}
              <section
                aria-label="Build log"
                className="relative min-h-96 flex-1 max-md:min-h-[32rem]"
              >
                <div className="absolute inset-0">
                  <Log deploy={deploy} name={app?.slug ?? 'deploy'} goingBack={goingBack} />
                </div>
              </section>
            </>
          )}
        </Load>
      </Screen>
    </div>
  )
}

/** What a person wants to know first, in one row. */
function Strip(props: {
  deploy: Deploy
  liveId?: string | null | undefined
  team?: string | undefined
}) {
  const { deploy } = props
  const { word, look } = statusOf(deploy)
  const facts = [
    {
      title: 'Status',
      value: (
        <output aria-label="State of the deploy">
          <Answer to={word}>
            <StateLine look={look} word={word} />
          </Answer>
        </output>
      ),
    },
    {
      title: 'Visitors see',
      value: <Fact icon={Eye}>{deploy.live ? 'This deploy' : <LiveNow id={props.liveId} />}</Fact>,
    },
    // Nobody knows when a failed one ended.
    ...(deploy.state === 'failed'
      ? []
      : [
          {
            title: 'Took',
            value: (
              <Fact icon={Timer}>
                <Took deploy={deploy} or="–" />
              </Fact>
            ),
          },
        ]),
    {
      title: 'Started',
      value: (
        <Fact icon={Calendar}>
          <When at={deploy.created_at} />
        </Fact>
      ),
    },
    {
      title: 'Started by',
      value: (
        <Fact icon={deploy.trigger === 'manual' ? UserRound : Zap}>
          {props.team ? <Starter deploy={deploy} team={props.team} /> : startedBy(deploy)}
        </Fact>
      ),
    },
    deploy.pasted
      ? { title: 'Made from', value: <Fact icon={FileText}>A pasted Dockerfile</Fact> }
      : {
          title: 'Commit',
          value: (
            <Fact icon={GitCommitHorizontal}>
              {deploy.commit_sha || deploy.branch ? <Commit deploy={deploy} /> : 'Not known'}
            </Fact>
          ),
        },
  ]
  return <Facts facts={facts} />
}

function Fact({ icon: Icon, children }: { icon: LucideIcon; children: ReactNode }) {
  return (
    <span className="flex min-w-0 items-center gap-2">
      <Icon size={16} className="shrink-0 text-muted" />
      <span className="truncate">{children}</span>
    </span>
  )
}

function Starter({ deploy, team }: { deploy: Deploy; team: string }) {
  const members = useMembers(team)
  return startedBy(deploy, members.data?.find((one) => one.user_id === deploy.actor_id)?.name)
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
  const pasted = service.source?.kind === 'inline'
  const start = (no_cache: boolean) =>
    again.mutate({
      params: { path: { id: service.id } },
      // A pasted Dockerfile has no commits, also if an older version came from Git.
      body: { commit_sha: (!pasted && deploy.commit_sha) || null, ...(no_cache && { no_cache }) },
    })
  const stop = api.useMutation('post', '/deploys/{id}/cancel', {
    // Also if it was refused, because then the deploy is already over.
    onSettled: refresh,
  })
  const mayGoBack =
    !isTemplate(service) &&
    deploy.state === 'ready' &&
    !deploy.live &&
    can('deploys.rollback', place)
  return (
    <>
      <BarActions>
        {isRunning(deploy) && can('deploys.create', place) && (
          <Button look="warn-soft" disabled={stop.isPending} onClick={() => stop.mutate(path)}>
            Stop
          </Button>
        )}
        {!isTemplate(service) && !isRunning(deploy) && can('deploys.create', place) && (
          <Button
            look={deploy.state === 'ready' ? 'go-soft' : 'go'}
            disabled={again.isPending}
            onClick={() => start(false)}
          >
            Deploy again
          </Button>
        )}
        {service.source &&
          service.source.kind !== 'image' &&
          !isRunning(deploy) &&
          can('deploys.create', place) && (
            <Button
              look="plain"
              aria-label="Build again without cache"
              title="Makes everything again, instead of using what earlier builds left"
              disabled={again.isPending}
              onClick={() => start(true)}
            >
              Without cache
            </Button>
          )}
        {deploy.pasted && can('services.update', place) && (
          <VersionDockerfile app={service} deployId={deploy.id} number={deploy.number} />
        )}
        {mayGoBack && (
          <Button
            look="warn"
            aria-label="Go back to this deploy"
            disabled={props.goingBack}
            onClick={() => setAsking(true)}
          >
            <span>
              Go back<span className="max-md:hidden"> to this deploy</span>
            </span>
          </Button>
        )}
        {deploy.live && service.url && (
          <a href={service.url} target="_blank" rel="noreferrer" className={buttonLook()}>
            Visit
          </a>
        )}
      </BarActions>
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
    </>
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
    <div className={`rounded-lg border px-5 py-4 ${grounds.building}`}>
      <StateLine
        look="building"
        word={late ? 'This deploy is still not live' : 'Going back to this deploy'}
      />
      <p className="mt-1 pl-6 text-muted">{withDatabase ? WITH_DATABASE : late ? LATE : SOON}</p>
    </div>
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
  return (
    <LiveLog fill key={round} of={{ deploy: deploy.id }} name={`${name}-deploy-${deploy.number}`} />
  )
}

const STEP_LOOKS = {
  done: { look: 'live', word: 'done' },
  now: { look: 'building', word: 'now' },
  failed: { look: 'failed', word: 'failed here' },
  next: { look: 'asleep', word: 'to come' },
} as const

/** How far it is, or what went wrong and why. */
function Progress({ deploy }: { deploy: Deploy }) {
  const steps = deploy.state === 'ready' ? undefined : stepsOf(deploy)
  if (!steps && !deploy.reason) return null
  const wait = waitOf(deploy)
  const trouble = troubleOf(deploy)
  // That of one that waits is in `wait`.
  const reason = deploy.reason && !wait ? reasonOf(deploy.reason) : undefined
  return (
    <div
      className={`contain-inline-size rounded-lg border motion-safe:transition-colors motion-safe:duration-300 ${grounds[isRunning(deploy) ? 'building' : trouble ? 'failed' : 'asleep']}`}
    >
      {steps && (
        <ol
          aria-label="Steps"
          className="flex flex-wrap items-center gap-x-3 gap-y-2 border-inherit px-5 py-3 not-last:border-b"
        >
          {steps.map(({ title, place }, at) => (
            <li
              key={title}
              aria-current={place === 'now' ? 'step' : undefined}
              className={`flex items-center gap-2 ${place === 'next' || place === 'done' ? 'text-muted' : 'font-medium'}`}
            >
              {at > 0 && (
                <span aria-hidden="true" className="mr-1 h-px w-6 bg-line-strong max-md:hidden" />
              )}
              <Answer to={place}>
                <StateIcon look={STEP_LOOKS[place].look} />
              </Answer>
              {title}
              <span className="sr-only">({STEP_LOOKS[place].word})</span>
            </li>
          ))}
        </ol>
      )}
      {wait && <p className="px-5 py-4 wrap-anywhere">{wait}.</p>}
      {reason && (
        <div className="px-5 py-4">
          {trouble && <p className="font-medium text-failed">{trouble}</p>}
          <p className="wrap-anywhere whitespace-pre-wrap">{reason.text}</p>
          {reason.lines && (
            <pre className="mt-3 max-h-60 overflow-y-auto rounded-md border border-line bg-page/60 px-4 py-3 font-mono text-xs/5 wrap-anywhere whitespace-pre-wrap text-muted [font-variant-ligatures:none]">
              {reason.lines.split('\n').map(clean).join('\n')}
            </pre>
          )}
        </div>
      )}
    </div>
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
  if (!id) return 'Nothing yet'
  if (!live.data) return '–'
  return (
    <Link to="/deploys/$deployId" params={{ deployId: live.data.id }} className="underline">
      Deploy {live.data.number}
    </Link>
  )
}
