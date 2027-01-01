import { HardDrive, TriangleAlert } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { DiskSpace as Space, MeasuredSpace, Project, Service, Watched } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { Time } from '../projects/parts'
import { Box } from '../servers/parts'
import { bytes } from '../usage/usage'
import { gbOf, mbOf, shareOf } from './size'

/** What an app takes on the disk, and what Podnest does when it is a lot. */
export function DiskSpace({ app, project }: { app: Service; project: Project }) {
  const may = useCan()('services.update', { ...app, team_id: project.team_id })
  const params = { path: { id: app.id } }
  const space = api.useQuery(
    'get',
    '/services/{id}/disk',
    { params },
    // The first count comes within minutes, the others are ten minutes apart.
    {
      refetchInterval: ({ state: { data } }) =>
        data?.watched ? (data.measured ? 60_000 : 10_000) : false,
    },
  )
  const refresh = useRefresh()
  const { ask, pending, error, question } = useAskFirst<Watched | null>({
    title: 'Let Podnest stop this app?',
    action: 'Save',
    send: async (watched, plan) => {
      const query = { plan }
      return (
        await client.PUT('/services/{id}/disk', { params: { ...params, query }, body: { watched } })
      ).data
    },
    done: async (answer) => {
      offerUndo('The disk space settings were saved.', answer)
      await refresh()
    },
  })
  return (
    <Box
      title="Disk space"
      icon={HardDrive}
      about={
        space.data?.measured && (
          <>
            Counted <Time at={space.data.measured.at} />
          </>
        )
      }
      actions={
        may &&
        space.data?.watched && (
          <Button look="quiet" disabled={pending} onClick={() => ask(null)}>
            Switch off
          </Button>
        )
      }
    >
      <Load query={space}>
        {(found) =>
          found.watched ? (
            <div className="grid gap-x-10 gap-y-6 lg:grid-cols-2">
              <Numbers space={found} size={found.watched.alert_mb ?? undefined} />
              {may && (
                <Form
                  key={JSON.stringify(found.watched)}
                  saved={found.watched}
                  pending={pending}
                  error={error}
                  save={ask}
                />
              )}
            </div>
          ) : (
            <Off
              start={may ? () => ask({ stop_app: false }) : undefined}
              pending={pending}
              error={error}
            />
          )
        }
      </Load>
      {question}
    </Box>
  )
}

type OffProps = { start?: () => void; pending: boolean; error: unknown }

const Off = ({ start, pending, error }: OffProps) => (
  <div className="flex flex-col gap-3">
    <div className="flex flex-wrap items-center justify-between gap-4">
      <div className="min-w-0 flex-1 basis-60">
        <p className="font-medium">Podnest does not count the files of this app</p>
        <p className="text-muted">
          Podnest can count what the app and its volumes take, about every 10 minutes, and tell your
          team before it is too much. This is some work for the server&rsquo;s disk, so it is off
          until somebody switches it on.
        </p>
      </div>
      {start && (
        <Button look="go-soft" disabled={pending} onClick={start}>
          Measure disk space
        </Button>
      )}
    </div>
    <Problem error={error} />
  </div>
)

function Numbers({ space, size }: { space: Space; size: number | undefined }) {
  const { measured, problem } = space
  return (
    <div className="flex min-w-0 flex-col gap-4">
      {space.stopped && (
        <Note>
          Podnest stopped this app because of its disk space. Its data is still there. If you start
          it, it runs for an hour at least, so that you can make room.
        </Note>
      )}
      {space.runs_until && (
        <Note>
          The app was started again. If it still takes too much, Podnest stops it after{' '}
          {new Date(space.runs_until).toLocaleTimeString(undefined, {
            hour: '2-digit',
            minute: '2-digit',
          })}
          .
        </Note>
      )}
      {problem && (
        <Note>
          The last count did not work{measured && ', so these numbers are older'}. {problem}
        </Note>
      )}
      {measured ? (
        <Counted measured={measured} size={size} />
      ) : (
        !problem && <p className="text-muted">The first numbers come in a few minutes.</p>
      )}
    </div>
  )
}

const Note = ({ children }: { children: React.ReactNode }) => (
  <p className="flex gap-3 rounded-md border border-building/30 bg-building-bg px-4 py-3">
    <TriangleAlert size={16} className="mt-0.5 shrink-0 text-building" />
    <span className="min-w-0 wrap-anywhere">{children}</span>
  </p>
)

function Counted({ measured, size }: { measured: MeasuredSpace; size: number | undefined }) {
  const share = size && shareOf(measured.total_bytes, size)
  const parts = [
    { id: 'app', name: 'Outside of volumes', bytes: measured.container_bytes },
    ...measured.volumes,
  ]
  return (
    <>
      <div className="flex flex-col gap-2">
        <p className="tabular-nums">
          <span className="text-2xl font-semibold">{bytes(measured.total_bytes)}</span>
          {size && <span className="text-muted"> of {bytes(size * 1024 ** 2)}</span>}
        </p>
        {share !== undefined && (
          <div aria-hidden="true" className="h-1.5 overflow-hidden rounded-full bg-line-strong">
            <div
              className={`h-full rounded-full ${share >= 100 ? 'bg-failed' : share >= 80 ? 'bg-building' : 'bg-text'}`}
              style={{ width: `${share}%` }}
            />
          </div>
        )}
      </div>
      <dl className="divide-y divide-line">
        {parts.map((part) => (
          <div key={part.id} className="flex justify-between gap-4 py-2">
            <dt className="min-w-0 wrap-anywhere text-muted">{part.name ?? 'A volume'}</dt>
            <dd className="tabular-nums">{bytes(part.bytes)}</dd>
          </div>
        ))}
      </dl>
      <p className="text-muted">
        Not counted: images, logs, folders of the server and volumes in the bin. What is outside of
        volumes belongs to one version of the app. Older versions that are still on the server count
        too.
      </p>
    </>
  )
}

type FormProps = {
  saved: Watched
  pending: boolean
  error: unknown
  save: (watched: Watched) => void
}

function Form({ saved, pending, error, save }: FormProps) {
  const [size, setSize] = useState(saved.alert_mb ? gbOf(saved.alert_mb) : '')
  const [stop, setStop] = useState(saved.stop_app ?? false)
  const [wrong, setWrong] = useState(false)
  const none = size.trim() === ''
  const wanted: Watched = none ? { stop_app: false } : { alert_mb: mbOf(size), stop_app: stop }
  const bad = !none && wanted.alert_mb === undefined
  const same =
    !bad &&
    (wanted.alert_mb ?? null) === (saved.alert_mb ?? null) &&
    wanted.stop_app === saved.stop_app
  return (
    <form
      className="flex max-w-120 flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        setWrong(bad)
        if (!bad && !same) save(wanted)
      }}
    >
      <Field
        label="Size in GB"
        name="alert_mb"
        inputMode="decimal"
        autoComplete="off"
        placeholder="Only measure"
        value={size}
        error={error}
        hint="Your team hears at 80% of it, and again when the app reaches it."
        onChange={(event) => setSize(event.target.value)}
      />
      {!none && (
        <fieldset className="flex flex-col gap-3">
          <legend className="mb-3 font-medium">When the app reaches it</legend>
          <Check
            type="radio"
            name="then"
            label="Only tell the team"
            hint="The app goes on and can use more."
            checked={!stop}
            onChange={() => setStop(false)}
          />
          <Check
            type="radio"
            name="then"
            label="Tell the team and stop the app"
            hint="Visitors see that it is stopped. Podnest deletes nothing. The app can go over the size before the next count."
            checked={stop}
            onChange={() => setStop(true)}
          />
        </fieldset>
      )}
      {wrong && <Problem error={new Error('Write a size such as 10 or 0.5.')} />}
      <Problem error={error} fields={['alert_mb']} />
      {!same && (
        <Button type="submit" look="plain" className="self-start" disabled={pending}>
          Save
        </Button>
      )}
    </form>
  )
}
