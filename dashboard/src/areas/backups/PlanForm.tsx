import { useState } from 'react'
import { api } from '../../api/client'
import type { BackupPlan, BackupStore } from '../../api/schema'
import { Field } from '../../ui'
import { Select } from '../../ui/fields'
import { FormWindow } from '../teams/parts'
import {
  only as onlyPart,
  PODNEST,
  type Source,
  sourceName,
  useAdvice,
  useMayCreate,
  useRefresh,
} from './data'
import { Advice, PartSelect, PodnestHint, SourceSelect, StoreSelect } from './parts'
import { limit, planChanges } from './plan-form'
import { type Schedule, read, weekdays, write } from './schedule'

const fields = [
  'service_id',
  'part',
  'store_id',
  'schedule',
  'time_zone',
  'keep_count',
  'keep_days',
]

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
  const [zone, setZone] = useState(
    plan?.time_zone ?? new Intl.DateTimeFormat().resolvedOptions().timeZone,
  )
  const [count, setCount] = useState(plan ? String(plan.keep_count ?? '') : '7')
  const [days, setDays] = useState(String(plan?.keep_days ?? ''))

  const all = only ? [only] : may
  const whole = sources.get(serviceId ?? '') ?? all.find(({ id }) => id === serviceId)
  const source = whole && onlyPart(whole, part)
  const team = source?.team_id
  const stores = props.stores.filter((store) => !team || store.team_id === team)
  const store = stores.find(({ id }) => id === storeId) ?? stores[0]

  const advice = useAdvice(source, store?.id)

  const onSuccess = async () => {
    await refresh('/backup-plans')
    close()
  }
  const create = api.useMutation('post', '/backup-plans', { onSuccess })
  const change = api.useMutation('patch', '/backup-plans/{id}', { onSuccess })
  const error = create.error ?? change.error

  const submit = () => {
    if (!store || !serviceId) return
    const form = {
      store_id: store.id,
      schedule: write(schedule),
      time_zone: zone.trim(),
      keep_count: limit(count),
      keep_days: limit(days),
    }
    if (!plan)
      return create.mutate({ body: { service_id: serviceId, ...(part && { part }), ...form } })
    const body = planChanges(plan, form)
    if (Object.keys(body).length === 0) return close()
    change.mutate({ params: { path: { id: plan.id } }, body })
  }

  return (
    <FormWindow
      title={
        plan || only ? `Schedule of ${plan ? sourceName(plan, sources) : only?.name}` : 'New plan'
      }
      action={plan ? 'Save' : 'Create plan'}
      pending={create.isPending || change.isPending || !store || advice.nothing}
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
        list="backup-time-zones"
        value={zone}
        error={error}
        onChange={(event) => setZone(event.target.value)}
      />
      <datalist id="backup-time-zones">
        {['UTC', ...Intl.supportedValuesOf('timeZone')].map((name) => (
          <option key={name} value={name}>
            {name}
          </option>
        ))}
      </datalist>
      <div className="grid items-start gap-4 sm:grid-cols-2">
        <Field
          label="How many to keep"
          name="keep_count"
          type="number"
          min={1}
          step={1}
          value={count}
          error={error}
          hint="Older ones are deleted. Leave it empty for no limit."
          onChange={(event) => setCount(event.target.value)}
        />
        <Field
          label="How many days to keep them"
          name="keep_days"
          type="number"
          min={1}
          step={1}
          value={days}
          error={error}
          hint="Leave it empty for no limit."
          onChange={(event) => setDays(event.target.value)}
        />
      </div>
    </FormWindow>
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
