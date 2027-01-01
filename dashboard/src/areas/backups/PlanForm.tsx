import { useState } from 'react'
import { api, client } from '../../api/client'
import type { BackupPlan, BackupStore, EditBackupPlan } from '../../api/schema'
import { Field } from '../../ui'
import { Select } from '../../ui/fields'
import { ownZone, zoneNames } from '../../ui/zones'
import { useAskFirst } from '../projects/AskFirst'
import { FormWindow } from '../teams/parts'
import {
  only as onlyPart,
  PODNEST,
  type Source,
  sourceName,
  storeFor,
  useAdvice,
  useMayCreate,
  useRefresh,
} from './data'
import { Advice, PartSelect, PodnestHint, SourceSelect, StoreSelect } from './parts'
import { keepsOf, mayLose, type Numbers, planChanges, type Way, wayOf } from './plan-form'
import { type Schedule, read, weekdays, write } from './schedule'

const fields = [
  'service_id',
  'part',
  'store_id',
  'schedule',
  'time_zone',
  'keep_count',
  'keep_days',
  'keep_daily',
  'keep_weekly',
  'keep_monthly',
]

const ZONES = zoneNames()

export function PlanForm(props: {
  plan?: BackupPlan
  /** What a new plan is for, if that is already chosen. */
  only?: Source
  stores: BackupStore[]
  sources: Map<string, Source>
  close: () => void
}) {
  const { plan, only, sources, close } = props
  const may = useMayCreate(sources)
  const refresh = useRefresh()
  const [serviceId, setServiceId] = useState(
    plan ? (plan.service_id ?? PODNEST) : (only ?? may[0])?.id,
  )
  const [part, setPart] = useState(plan?.part ?? '')
  const [storeId, setStoreId] = useState(plan?.store_id)
  const [schedule, setSchedule] = useState<Schedule>(
    plan ? read(plan.schedule) : { every: 'day', time: '03:00' },
  )
  const [zone, setZone] = useState(plan?.time_zone ?? ownZone())
  const [way, setWay] = useState<Way>(wayOf(plan))
  const [numbers, setNumbers] = useState(() => startNumbers(plan))

  const all = only ? [only] : may
  const whole = sources.get(serviceId ?? '') ?? all.find(({ id }) => id === serviceId)
  const source = whole && onlyPart(whole, part)
  const team = source?.team_id
  const stores = props.stores.filter((store) => !team || store.team_id === team)
  const store = storeFor(stores, storeId)

  const advice = useAdvice(source, store?.id)

  const onSuccess = async () => {
    await refresh('/backup-plans')
    close()
  }
  const create = api.useMutation('post', '/backup-plans', { onSuccess })
  const change = api.useMutation('patch', '/backup-plans/{id}', { onSuccess })
  const stricter = useAskFirst<EditBackupPlan>({
    title: 'Delete older backups?',
    action: 'Save and delete them',
    send: async (body, look) => {
      const params = { path: { id: plan?.id ?? '' }, query: { plan: look } }
      return (await client.PATCH('/backup-plans/{id}', { params, body })).data
    },
    done: onSuccess,
  })
  const error = create.error ?? change.error ?? stricter.error

  const submit = () => {
    if (!store || !serviceId) return
    const form = {
      store_id: store.id,
      schedule: write(schedule),
      time_zone: zone.trim(),
      ...keepsOf(way, numbers),
    }
    if (!plan)
      return create.mutate({ body: { service_id: serviceId, ...(part && { part }), ...form } })
    const body = planChanges(plan, form)
    if (Object.keys(body).length === 0) return close()
    if (mayLose(body)) return stricter.ask(body)
    change.mutate({ params: { path: { id: plan.id } }, body })
  }

  if (stricter.question) return stricter.question
  return (
    <FormWindow
      title={
        plan || only ? `Schedule of ${plan ? sourceName(plan, sources) : only?.name}` : 'New plan'
      }
      action={plan ? 'Save' : 'Create plan'}
      pending={create.isPending || change.isPending || stricter.pending || !store || advice.nothing}
      error={error}
      fields={fields}
      send={submit}
      close={close}
    >
      {!plan && !only && (
        <SourceSelect
          sources={may}
          value={serviceId ?? ''}
          error={error}
          choose={(id) => {
            setServiceId(id)
            setPart('')
          }}
        />
      )}
      {!plan && <PartSelect source={whole} value={part} error={error} choose={setPart} />}
      <PodnestHint id={serviceId ?? ''} />
      <StoreSelect stores={stores} value={store?.id} error={error} choose={setStoreId} />
      <Advice of={advice} />
      <ScheduleFields value={schedule} error={error} change={setSchedule} />
      <Field
        label="Time zone"
        name="time_zone"
        required
        suggestions={ZONES}
        value={zone}
        error={error}
        onChange={(event) => setZone(event.target.value)}
      />
      <KeepFields
        way={way}
        numbers={numbers}
        error={error}
        choose={setWay}
        change={(part) => setNumbers({ ...numbers, ...part })}
      />
    </FormWindow>
  )
}

/** A plan that gets days, weeks and months for the first time starts with a common choice. */
function startNumbers(plan: BackupPlan | undefined): Numbers {
  const text = (value: number | null | undefined) => String(value ?? '')
  const byTime = wayOf(plan) === 'time'
  return {
    count: plan ? text(plan.keep_count) : '7',
    days: text(plan?.keep_days),
    daily: byTime ? text(plan?.keep_daily) : '7',
    weekly: byTime ? text(plan?.keep_weekly) : '4',
    monthly: byTime ? text(plan?.keep_monthly) : '6',
  }
}

function KeepFields(props: {
  way: Way
  numbers: Numbers
  error: unknown
  choose: (way: Way) => void
  change: (part: Partial<Numbers>) => void
}) {
  const { way, numbers, error, choose, change } = props
  const number = (key: keyof Numbers, name: string, label: string, hint?: string) => (
    <Field
      label={label}
      name={name}
      type="number"
      min={1}
      step={1}
      value={numbers[key]}
      error={error}
      hint={hint}
      onChange={(event) => change({ [key]: event.target.value })}
    />
  )
  const total = Number(numbers.daily) + Number(numbers.weekly) + Number(numbers.monthly)
  return (
    <>
      <Select
        label="Which ones to keep"
        value={way}
        onChange={(event) => choose(event.target.value as Way)}
      >
        <option value="newest">The newest ones</option>
        <option value="time">Some by day, week and month</option>
      </Select>
      {way === 'newest' ? (
        <div className="grid items-start gap-4 sm:grid-cols-2">
          {number(
            'count',
            'keep_count',
            'How many to keep',
            'Older ones are deleted. Leave it empty for no limit.',
          )}
          {number(
            'days',
            'keep_days',
            'How many days to keep them',
            'Leave it empty for no limit.',
          )}
        </div>
      ) : (
        <>
          <div className="grid grid-cols-3 items-start gap-4">
            {number('daily', 'keep_daily', 'Days')}
            {number('weekly', 'keep_weekly', 'Weeks')}
            {number('monthly', 'keep_monthly', 'Months')}
          </div>
          <p className="text-muted">
            {total > 0
              ? `Keeps the last backup of each of them, so at most ${total}, and the newest one until it is checked. All others are deleted.`
              : 'Without any number, every backup is kept.'}
          </p>
        </>
      )}
    </>
  )
}

function ScheduleFields(props: {
  value: Schedule
  error: unknown
  change: (schedule: Schedule) => void
}) {
  const { value, error, change } = props
  const time = 'time' in value ? value.time : '03:00'
  const starts: Record<Schedule['every'], Schedule> = {
    hour: { every: 'hour', minute: 0 },
    day: { every: 'day', time },
    week: { every: 'week', day: 1, time },
    month: { every: 'month', day: 1, time },
    own: { every: 'own', cron: write(value) },
  }
  return (
    <>
      <Select
        label="How often"
        value={value.every}
        onChange={(event) => change(starts[event.target.value as Schedule['every']])}
      >
        <option value="hour">Every hour</option>
        <option value="day">Every day</option>
        <option value="week">Every week</option>
        <option value="month">Every month</option>
        <option value="own">Own schedule</option>
      </Select>
      {value.every === 'hour' && (
        <Field
          label="Minutes past the hour"
          name="schedule"
          type="number"
          min={0}
          max={59}
          required
          value={value.minute}
          error={error}
          onChange={(event) => change({ every: 'hour', minute: event.target.valueAsNumber || 0 })}
        />
      )}
      {value.every === 'week' && (
        <Select
          label="Day"
          value={value.day}
          onChange={(event) => change({ ...value, day: Number(event.target.value) })}
        >
          {weekdays.map((name, day) => (
            <option key={name} value={day}>
              {name}
            </option>
          ))}
        </Select>
      )}
      {value.every === 'month' && (
        <Select
          label="Day of the month"
          value={value.day}
          onChange={(event) => change({ ...value, day: Number(event.target.value) })}
        >
          {Array.from({ length: 31 }, (_, index) => index + 1).map((day) => (
            <option key={day} value={day}>
              {day > 28 ? `${day}, skipped in shorter months` : day}
            </option>
          ))}
        </Select>
      )}
      {'time' in value && (
        <Field
          label="Time"
          name="schedule"
          type="time"
          required
          value={value.time}
          error={error}
          onChange={(event) => change({ ...value, time: event.target.value })}
        />
      )}
      {value.every === 'own' && (
        <Field
          label="Schedule"
          name="schedule"
          required
          value={value.cron}
          error={error}
          hint="Five cron fields: minute, hour, day of the month, month, day of the week."
          onChange={(event) => change({ every: 'own', cron: event.target.value })}
        />
      )}
    </>
  )
}
