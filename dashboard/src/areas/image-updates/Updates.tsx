import { Link } from '@tanstack/react-router'
import { Bell, BellOff, type LucideIcon, RefreshCw } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { ImageUpdates, Project, Service, WantedImageUpdates } from '../../api/schema'
import { Button, buttonLook, Empty, Load, Panel, Problem } from '../../ui'
import { Facts, Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { useStartDeploy } from '../deploys/parts'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { Time } from '../projects/parts'
import { HOURS, isSame, type Mode, ownTimeZone, stateOf, timeZones } from './words'

type Props = { app: Service; project: Project }

/** Newer versions of the image that an app or a one-click service runs. */
export default function Updates({ app, project }: Props) {
  const updates = api.useQuery(
    'get',
    '/services/{id}/image-updates',
    { params: { path: { id: app.id } } },
    { refetchInterval: 10_000 },
  )
  return (
    <Load query={updates}>
      {(now) =>
        now.impossible && now.mode === 'off' ? (
          <Empty>{now.impossible}</Empty>
        ) : (
          <div className="flex flex-col gap-6">
            <Now app={app} project={project} updates={now} />
            {/* After saving, the form starts again from what was saved. */}
            <Choice
              key={`${now.mode} ${now.hour} ${now.time_zone}`}
              app={app}
              project={project}
              updates={now}
            />
          </div>
        )
      }
    </Load>
  )
}

const place = ({ app, project }: Props) => ({
  team_id: project.team_id,
  project_id: project.id,
  environment_id: app.environment_id,
})

function Now({ updates, ...props }: Props & { updates: ImageUpdates }) {
  const { app } = props
  const can = useCan()
  const start = useStartDeploy()
  const isTemplate = app.kind === 'template'
  const said = stateOf(updates, isTemplate ? 'service' : 'app')
  const { update_at, held_back, looked_at, image } = updates
  const helps = updates.state === 'newer' || updates.state === 'nothing_newer'
  return (
    <Section title="Version">
      <Facts
        facts={[
          { title: 'Status', value: <Status look={said.look}>{said.word}</Status> },
          {
            title: isTemplate ? 'Service' : 'Image',
            value: (
              <span className={isTemplate ? undefined : 'font-mono'} title={image ?? undefined}>
                {image ?? app.source?.repo ?? 'Not known yet'}
              </span>
            ),
          },
          { title: 'Last look', value: looked_at ? <Time at={looked_at} /> : 'Not yet' },
          ...(update_at
            ? [
                {
                  title: 'Next update',
                  value: held_back ? (
                    'Waits'
                  ) : (
                    <time dateTime={new Date(update_at).toISOString()}>
                      {new Date(update_at).toLocaleString(undefined, {
                        weekday: 'short',
                        hour: '2-digit',
                        minute: '2-digit',
                      })}
                    </time>
                  ),
                },
              ]
            : []),
        ]}
      />
      <Panel>
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div className="min-w-0 flex-1 basis-72">
            <p className="wrap-anywhere">{said.text}</p>
            {held_back && (
              <p className="text-muted">It does not update by itself right now. {held_back}</p>
            )}
          </div>
          {helps && isTemplate && (
            <Link
              to="/templates/installed/$serviceId"
              params={{ serviceId: app.id }}
              className={buttonLook('plain')}
            >
              See the update
            </Link>
          )}
          {helps && !isTemplate && can('deploys.create', place(props)) && (
            <Button
              look="go-soft"
              disabled={start.isPending}
              onClick={() => start.mutate({ params: { path: { id: app.id } }, body: {} })}
            >
              Update now
            </Button>
          )}
        </div>
      </Panel>
      <Problem error={start.error} />
    </Section>
  )
}

const CHOICES: { mode: Mode; title: string; about: string; Icon: LucideIcon }[] = [
  { mode: 'off', title: 'Do nothing', about: 'Podnest does not look.', Icon: BellOff },
  {
    mode: 'tell',
    title: 'Tell the team',
    about: 'A message where your alerts go, once for each version.',
    Icon: Bell,
  },
  {
    mode: 'auto',
    title: 'Update by itself',
    about: 'At the hour you choose. The old version stays live if the new one does not work.',
    Icon: RefreshCw,
  },
]

type OptionProps = {
  title: string
  about: string
  Icon: LucideIcon
  checked: boolean
  choose: () => void
}

/** Like `Pick`, with a picture of what happens. */
function Option({ title, about, Icon, checked, choose }: OptionProps) {
  return (
    <label className="relative flex cursor-pointer items-start gap-3 rounded-lg border border-line bg-raised p-5 shadow-card transition-colors hover:border-line-strong hover:bg-selected has-checked:border-text has-checked:bg-selected has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-text max-md:p-4">
      <input
        type="radio"
        name="mode"
        aria-label={title}
        checked={checked}
        onChange={choose}
        className="absolute inset-0 cursor-pointer appearance-none rounded-lg outline-none"
      />
      <span className="grid size-10 shrink-0 place-items-center rounded-md border border-line-strong/60 bg-selected">
        <Icon size={18} aria-hidden="true" />
      </span>
      <span className="min-w-0">
        <span className="block text-base font-semibold">{title}</span>
        <span className="block text-muted">{about}</span>
      </span>
    </label>
  )
}

function Choice({ updates, ...props }: Props & { updates: ImageUpdates }) {
  const { app } = props
  const can = useCan()
  const refresh = useRefresh()
  const [mode, setMode] = useState<Mode>(updates.mode)
  const [hour, setHour] = useState(updates.hour ?? 3)
  const [zone, setZone] = useState(updates.time_zone ?? ownTimeZone())
  const wanted: WantedImageUpdates = mode === 'auto' ? { mode, hour, time_zone: zone } : { mode }
  const save = useAskFirst({
    title: `Let ${app.name} update by itself?`,
    action: 'Update by itself',
    send: async (body: WantedImageUpdates, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/image-updates', { params, body })).data
    },
    done: async (answer) => {
      offerUndo('The choice was saved.', answer)
      await refresh()
    },
  })
  const may = can('services.update', place(props))
  if (!may) return null
  const choices = CHOICES.filter((one) => one.mode !== 'auto' || app.kind !== 'template')
  return (
    <Section
      title="When a newer version is out"
      about={
        app.kind === 'template'
          ? 'Podnest looks in its own list of tested versions, which grows when Podnest is updated.'
          : 'Podnest asks the registry every 6 hours. It does not download anything for that.'
      }
    >
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          save.ask(wanted)
        }}
      >
        <fieldset className="grid gap-4 lg:grid-cols-3">
          <legend className="sr-only">When a newer version is out</legend>
          {choices.map((one) => (
            <Option
              key={one.mode}
              {...one}
              checked={mode === one.mode}
              choose={() => setMode(one.mode)}
            />
          ))}
        </fieldset>
        {mode === 'auto' && (
          <Panel>
            <div className="grid max-w-lg gap-4 sm:grid-cols-2">
              <Select
                label="Hour"
                name="hour"
                value={hour}
                onChange={(event) => setHour(Number(event.target.value))}
                error={save.error}
              >
                {HOURS.map((one) => (
                  <option key={one.hour} value={one.hour}>
                    {one.label}
                  </option>
                ))}
              </Select>
              <Select
                label="Time zone"
                name="time_zone"
                value={zone}
                onChange={(event) => setZone(event.target.value)}
                error={save.error}
              >
                {timeZones(zone, updates.time_zone).map((one) => (
                  <option key={one}>{one}</option>
                ))}
              </Select>
            </div>
          </Panel>
        )}
        {mode !== 'off' && (
          <p className="text-muted">
            Messages go to the places that you chose under{' '}
            <Link to="/servers/alerts" className="underline">
              Alerts
            </Link>
            {mode === 'auto'
              ? ', also when an update worked or failed.'
              : '. Without one, only this page says it.'}
          </p>
        )}
        <Problem error={save.error} fields={mode === 'auto' ? ['hour', 'time_zone'] : []} />
        <div>
          <Button type="submit" disabled={save.pending || isSame(updates, wanted)}>
            Save
          </Button>
        </div>
      </form>
      {save.question}
    </Section>
  )
}
