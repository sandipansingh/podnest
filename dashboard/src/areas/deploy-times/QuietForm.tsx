import { Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { api } from '../../api/client'
import type { DeployTimes, QuietTime, Service } from '../../api/schema'
import { Button, Field } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'
import { DAYS, daysInWords, endsNextDay, ownZone } from './times'

type Line = QuietTime & { key: number }

const WEEKDAYS = [1, 2, 3, 4, 5]
const EVENING: QuietTime = { days: [5], from: '17:00', until: '00:00' }
const STARTS: { title: string; quiet: QuietTime[] }[] = [
  {
    title: 'Friday evening to Monday morning',
    quiet: [
      EVENING,
      { days: [6, 7], from: '00:00', until: '00:00' },
      { days: [1], from: '00:00', until: '08:00' },
    ],
  },
  { title: 'Office hours', quiet: [{ days: WEEKDAYS, from: '09:00', until: '18:00' }] },
]

const withKeys = (quiet: QuietTime[], from = 0): Line[] =>
  quiet.map((one, index) => ({ ...one, key: from + index }))

export function QuietForm(props: { app: Service; times?: DeployTimes; close: () => void }) {
  const { app, times, close } = props
  const refresh = useRefresh()
  const [zone, setZone] = useState(times?.time_zone ?? ownZone())
  const [lines, setLines] = useState(() => withKeys(times?.quiet ?? [EVENING]))
  const set = api.useMutation('put', '/services/{id}/deploy-times', {
    onSuccess: async (answer, { body }) => {
      offerUndo(body.times ? 'The quiet times are saved.' : 'Deploys start at any time.', answer)
      close()
      await refresh()
    },
  })
  const next = Math.max(-1, ...lines.map(({ key }) => key)) + 1
  const change = (key: number, part: Partial<QuietTime>) =>
    setLines(lines.map((line) => (line.key === key ? { ...line, ...part } : line)))
  const send = () => {
    const quiet = lines.map(({ days, from, until }) => ({ days, from, until }))
    const body = { times: quiet.length > 0 ? { time_zone: zone.trim(), quiet } : null }
    set.mutate({ params: { path: { id: app.id } }, body })
  }
  return (
    <FormWindow
      wide
      title={`When ${app.name} is not deployed`}
      action="Save"
      pending={set.isPending || lines.some(({ days }) => days.length === 0)}
      error={set.error}
      fields={['time_zone']}
      send={send}
      close={close}
    >
      <p className="text-muted">
        A deploy that is asked for at these times waits until they are over. Going back to an
        earlier deploy always works.
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-muted">Start with</span>
        {STARTS.map(({ title, quiet }) => (
          <Button key={title} look="plain" onClick={() => setLines(withKeys(quiet, next))}>
            {title}
          </Button>
        ))}
      </div>
      {lines.length > 0 ? (
        <ul className="flex flex-col gap-3">
          {lines.map((line) => (
            <li key={line.key}>
              <QuietLine
                line={line}
                change={(part) => change(line.key, part)}
                remove={() => setLines(lines.filter(({ key }) => key !== line.key))}
              />
            </li>
          ))}
        </ul>
      ) : (
        <p className="rounded-md border border-line px-4 py-3">
          No quiet times. Deploys start at any time.
        </p>
      )}
      <Button
        look="plain"
        className="self-start"
        onClick={() => setLines([...lines, ...withKeys([EVENING], next)])}
      >
        <Plus size={16} />
        Add a time
      </Button>
      {lines.length > 0 && (
        <>
          <Field
            label="Time zone"
            name="time_zone"
            required
            list="deploy-time-zones"
            value={zone}
            error={set.error}
            onChange={(event) => setZone(event.target.value)}
          />
          <datalist id="deploy-time-zones">
            {['UTC', ...Intl.supportedValuesOf('timeZone')].map((name) => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </datalist>
        </>
      )}
    </FormWindow>
  )
}

function QuietLine(props: {
  line: Line
  change: (part: Partial<QuietTime>) => void
  remove: () => void
}) {
  const { line, change } = props
  const toggle = (day: number) =>
    change({
      days: line.days.includes(day)
        ? line.days.filter((one) => one !== day)
        : [...line.days, day].sort((one, other) => one - other),
    })
  const name = line.days.length > 0 ? daysInWords(line.days) : 'No day'
  return (
    <fieldset className="flex flex-col gap-3 rounded-md border border-line p-4">
      <legend className="sr-only">{name}</legend>
      <div className="flex items-start justify-between gap-3">
        <div className="flex flex-wrap gap-1.5">
          {DAYS.map((day, index) => {
            const on = line.days.includes(index + 1)
            return (
              <button
                key={day}
                type="button"
                aria-label={day}
                aria-pressed={on}
                className={`h-9 w-11 cursor-pointer rounded-md border transition-colors ${
                  on
                    ? 'border-line-strong bg-selected font-medium'
                    : 'border-line text-muted hover:border-line-strong hover:text-text'
                }`}
                onClick={() => toggle(index + 1)}
              >
                {day.slice(0, 3)}
              </button>
            )
          })}
        </div>
        <Button look="danger-soft" aria-label={`Remove ${name}`} onClick={props.remove}>
          <Trash2 size={16} />
        </Button>
      </div>
      <div className="grid grid-cols-2 items-start gap-4">
        <Field
          label="From"
          type="time"
          required
          value={line.from}
          onChange={(event) => change({ from: event.target.value })}
        />
        <Field
          label="Until"
          type="time"
          required
          value={line.until}
          hint={
            line.until !== '00:00'
              ? endsNextDay(line)
                ? 'On the next day'
                : undefined
              : line.from === line.until
                ? 'All day'
                : 'Midnight'
          }
          onChange={(event) => change({ until: event.target.value })}
        />
      </div>
      {line.days.length === 0 && <p className="text-failed">Choose at least one day.</p>}
    </fieldset>
  )
}
