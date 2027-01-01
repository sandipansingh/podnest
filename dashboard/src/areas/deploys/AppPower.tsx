import { Play, RotateCw, Square } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { closeUndo } from '../../ui/undo'
import { useRefresh } from '../projects/data'

/** Restart and stop, or start, for an app that was live before. For the bar on top of its page. */
export function AppPower({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const refresh = useRefresh()
  const [asking, setAsking] = useState<'stop' | 'restart'>()
  const params = { path: { id: app.id } }
  const close = () => {
    setAsking(undefined)
    stop.reset()
    restart.reset()
  }
  const stop = api.useMutation('post', '/services/{id}/stop', {
    onSuccess: async (answer) => {
      offerUndo(`${app.name} was stopped.`, answer)
      setAsking(undefined)
      await refresh()
    },
  })
  const start = api.useMutation('post', '/services/{id}/start', {
    onSuccess: closeUndo,
    // Also if it was refused, because then someone else was faster.
    onSettled: refresh,
  })
  const restart = api.useMutation('post', '/services/{id}/restart', {
    onSuccess: async () => {
      setAsking(undefined)
      await refresh()
    },
  })
  const place = { ...app, team_id: project.team_id }
  if (!app.live_deploy_id) return null
  if (app.stopped) {
    if (!can('services.update', place)) return null
    return (
      <>
        <Problem error={start.error} />
        <Button
          look="go-soft"
          className="h-9"
          disabled={start.isPending}
          onClick={() => start.mutate({ params })}
        >
          <Play size={16} />
          Start
        </Button>
      </>
    )
  }
  return (
    <>
      {can('services.restart', place) && (
        <Button look="warn-soft" className="h-9" onClick={() => setAsking('restart')}>
          <RotateCw size={16} className="md:hidden" />
          <span className="max-md:sr-only">Restart</span>
        </Button>
      )}
      {can('services.update', place) && (
        <Button look="warn-soft" className="h-9" onClick={() => setAsking('stop')}>
          <Square size={16} className="md:hidden" />
          <span className="max-md:sr-only">Stop</span>
        </Button>
      )}
      {asking === 'restart' && (
        <Confirm
          look="warn"
          title={`Restart ${app.name}?`}
          action="Restart"
          pending={restart.isPending}
          error={restart.error}
          onConfirm={() => restart.mutate({ params })}
          close={close}
        >
          <p>It does not answer for a moment. The version stays the same.</p>
        </Confirm>
      )}
      {asking === 'stop' && (
        <Confirm
          look="warn"
          title={`Stop ${app.name}?`}
          action="Stop"
          pending={stop.isPending}
          error={stop.error}
          onConfirm={() => stop.mutate({ params })}
          close={close}
        >
          <p>
            Visitors see that it is stopped, until someone starts it or goes back to a version. Its
            data stays.
          </p>
        </Confirm>
      )}
    </>
  )
}
