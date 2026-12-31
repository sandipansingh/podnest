import { useEffect, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Version } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useChangeSettings } from './data'
import { type Asked, progressOf } from './update'

const LATE = 2 * 60_000

/** Which version runs, whether the part that deploys apps is well, and updates. */
export function Updates({ automatic }: { automatic: boolean | undefined }) {
  const [asked, setAsked] = useState<Asked>()
  useEffect(() => {
    if (!asked || asked.late) return
    const timer = setTimeout(() => setAsked({ ...asked, late: true }), LATE)
    return () => clearTimeout(timer)
  }, [asked])
  const query = api.useQuery(
    'get',
    '/system/version',
    {},
    {
      // Podnest is away for a moment in the middle of it, so this keeps asking after an error too.
      refetchInterval: ({ state }) =>
        progressOf(state.data?.update, asked) === 'going' ? 3_000 : false,
    },
  )
  return (
    <Load query={query}>
      {(now) => (
        <>
          <Status now={now} going={progressOf(now.update, asked) === 'going'} />
          <Now now={now} progress={progressOf(now.update, asked)} asked={setAsked} />
          {automatic !== undefined && <Automatic on={automatic} />}
        </>
      )}
    </Load>
  )
}

function Status({ now, going }: { now: Version; going: boolean }) {
  // This page was loaded with the version from before an update.
  const [loaded] = useState(now.version)
  return (
    <>
      <p>Podnest {now.version}</p>
      {!going &&
        (now.engine.status === 'ok' ? (
          <p className="text-live">Deploys work</p>
        ) : (
          <p className="text-failed">{now.engine.message ?? 'Deploys do not work right now.'}</p>
        ))}
      {loaded !== now.version && (
        <Button look="plain" className="self-start" onClick={() => window.location.reload()}>
          Load the new dashboard
        </Button>
      )}
    </>
  )
}

type NowProps = {
  now: Version
  progress: ReturnType<typeof progressOf>
  asked: (asked: Asked) => void
}

function Now({ now, progress, asked }: NowProps) {
  const [open, setOpen] = useState(false)
  const can = useCan()
  const start = api.useMutation('post', '/system/update', {
    onSuccess: () => {
      asked({ last: now.update?.at ?? 0 })
      setOpen(false)
    },
  })
  const { update } = now
  return (
    <>
      <output className="empty:hidden">
        {progress === 'going' && (
          <span className="text-building">
            Updating. {update?.message || 'The dashboard may be away for about a minute.'}
          </span>
        )}
        {progress === 'done' && update && (
          <span className="text-muted">
            Last update: {update.message || 'done'} ({new Date(update.at ?? 0).toLocaleString()})
          </span>
        )}
      </output>
      {progress === 'failed' && update && (
        <Problem error={new Error(`The last update failed. ${update.message ?? ''}`.trim())} />
      )}
      {progress === 'late' && (
        <Problem
          error={
            new Error(
              'The server did not start the update. Run "podnest-admin update" on the server.',
            )
          }
        />
      )}
      {can('system.update') && (
        <Button
          look="plain"
          className="self-start"
          disabled={progress === 'going'}
          onClick={() => setOpen(true)}
        >
          Update Podnest
        </Button>
      )}
      {open && (
        <Confirm
          title="Update Podnest to the newest version?"
          action="Update Podnest"
          pending={start.isPending}
          error={start.error}
          onConfirm={() => start.mutate({})}
          close={() => {
            start.reset()
            setOpen(false)
          }}
        >
          <p>The dashboard is away for about a minute. Your sites keep running.</p>
        </Confirm>
      )}
    </>
  )
}

function Automatic({ on }: { on: boolean }) {
  const can = useCan()
  const save = useChangeSettings(
    on ? 'Automatic updates were switched off.' : 'Automatic updates were switched on.',
  )
  return (
    <>
      <Check
        label="Update by itself once a day"
        hint="A version that did not start is not tried again."
        checked={on}
        disabled={!can('settings.update') || save.isPending}
        onChange={(event) => save.change({ 'updates.automatic': event.target.checked })}
      />
      <Problem error={save.error} />
    </>
  )
}
