import { useQueryClient } from '@tanstack/react-query'
import { Link, useParams } from '@tanstack/react-router'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Deploy, Service } from '../../api/schema'
import { Button, Load, Panel, Problem, Screen } from '../../ui'
import { Confirm } from '../../ui/changes'
import { BuildLog } from './BuildLog'
import { refresh, useCanOn, useDeploy, useService } from './data'
import { Facts, Status, useStartDeploy } from './parts'
import { isRunning, stepsOf, summaryOf } from './words'

export default function OneDeploy() {
  const { deployId = '' } = useParams({ strict: false }) as { deployId?: string }
  // A new deploy starts with a fresh page: nothing asked, nothing scrolled.
  return <Page key={deployId} id={deployId} />
}

function Page({ id }: { id: string }) {
  const [askedBack, setAskedBack] = useState(false)
  const query = useDeploy(id, askedBack)
  const goingBack = askedBack && query.data?.live === false
  const service = useService(query.data?.service_id, goingBack)
  const name = service.data?.name
  return (
    <Screen title={query.data && name ? `${name}, deploy ${query.data.number}` : 'Deploy'}>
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
              {service.data && (
                <Actions
                  deploy={deploy}
                  service={service.data}
                  goingBack={goingBack}
                  onBack={() => setAskedBack(true)}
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
            {goingBack && (
              <Panel>
                <p className="font-medium">Going back to this deploy</p>
                <p className="text-muted">
                  It starts and must answer first. Until then, visitors see what they saw before. If
                  it cannot start, the reason is at the end of the log below.
                </p>
              </Panel>
            )}
            <Steps deploy={deploy} />
            {!deploy.live && !goingBack && <LiveNow id={service.data?.live_deploy_id} />}
            <BuildLog id={deploy.id} follow={isRunning(deploy) || goingBack} />
          </>
        )}
      </Load>
    </Screen>
  )
}

function Actions(props: {
  deploy: Deploy
  service: Service
  goingBack: boolean
  onBack: () => void
}) {
  const { deploy, service } = props
  const queries = useQueryClient()
  const can = useCanOn(service)
  const [asking, setAsking] = useState(false)
  const path = { params: { path: { id: deploy.id } } }
  const again = useStartDeploy()
  const stop = api.useMutation('post', '/deploys/{id}/cancel', {
    // Also if it was refused, because then the deploy is already over.
    onSettled: () => refresh(queries),
  })
  const back = api.useMutation('post', '/deploys/{id}/rollback', {
    onSuccess: async () => {
      setAsking(false)
      props.onBack()
      await refresh(queries)
    },
  })
  return (
    <div className="flex flex-col items-end gap-2">
      <div className="flex flex-wrap gap-2">
        {deploy.state === 'ready' && !deploy.live && can('deploys.rollback') && (
          <Button disabled={props.goingBack} onClick={() => setAsking(true)}>
            Go back to this deploy
          </Button>
        )}
        {isRunning(deploy) && can('deploys.create') && (
          <Button look="plain" disabled={stop.isPending} onClick={() => stop.mutate(path)}>
            Stop
          </Button>
        )}
        {!isRunning(deploy) && can('deploys.create') && (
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
        <Confirm
          title={`Go back to deploy ${deploy.number} of ${service.name}?`}
          action="Go back"
          pending={back.isPending}
          error={back.error}
          onConfirm={() => back.mutate({ ...path, body: {} })}
          close={() => {
            setAsking(false)
            back.reset()
          }}
        >
          <p>
            Visitors will see it as soon as it answers. It uses the env vars it was built with. New
            deploys wait until you resume automatic deploys.
          </p>
        </Confirm>
      )}
    </div>
  )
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
