import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { BackupPlan, BackupStore } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { StoreSelect } from './Backups'
import {
  type Source,
  sourceName,
  useMayCreate,
  usePlans,
  useRefresh,
  useSources,
  useStores,
} from './data'
import { Form, Item, List, StatusWord, Tabs } from './parts'
import { limit, planChanges } from './plan-form'
import { type Schedule, describe, read, weekdays, write } from './schedule'
import { keepText, timeText } from './words'

export default function Plans() {
  const plans = usePlans()
  const stores = useStores()
  const sources = useSources()
  const may = useMayCreate(sources.data)
  const [adding, setAdding] = useState(false)
  const ready = plans.data && stores.data && sources.data
  return (
    <Screen
      title="Backup plans"
      actions={
        ready &&
        !adding &&
        may.length > 0 && <Button onClick={() => setAdding(true)}>New plan</Button>
      }
    >
      <Tabs />
      {adding && stores.data && sources.data && (
        <PlanForm stores={stores.data} sources={sources.data} close={() => setAdding(false)} />
      )}
      <Load query={plans}>
        {(items) => (
          <Load query={stores}>
            {(places) => (
              <Load query={sources}>
                {(found) =>
                  items.length === 0 ? (
                    <Empty>There are no plans yet, so nothing is backed up by itself.</Empty>
                  ) : (
                    <List>
                      {items.map((plan) => (
                        <Row key={plan.id} plan={plan} stores={places} sources={found} />
                      ))}
                    </List>
                  )
                }
              </Load>
            )}
          </Load>
        )}
      </Load>
    </Screen>
  )
}

function Row(props: { plan: BackupPlan; stores: BackupStore[]; sources: Map<string, Source> }) {
  const { plan, stores, sources } = props
  const [editing, setEditing] = useState(false)
  const can = useCan()
  const refresh = useRefresh()
  const store = stores.find(({ id }) => id === plan.store_id)
  const name = sourceName(plan.service_id, sources)
  const place = (plan.service_id ? sources.get(plan.service_id) : undefined) ?? {
    team_id: store?.team_id ?? '',
  }
  const change = api.useMutation('patch', '/backup-plans/{id}', {
    onSuccess: () => refresh('/backup-plans'),
  })
  const remove = api.useMutation('delete', '/backup-plans/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`The backup plan of ${name} was deleted. Its backups stay.`, answer)
      await refresh('/backup-plans')
    },
  })
  const path = { id: plan.id }
  const busy = change.isPending || remove.isPending
  if (editing) {
    return (
      <Item>
        <PlanForm plan={plan} stores={stores} sources={sources} close={() => setEditing(false)} />
      </Item>
    )
  }
  return (
    <Item
      actions={
        <>
          {can('backups.update', place) && (
            <>
              <Button
                look="plain"
                aria-label={`Change the plan of ${name}`}
                disabled={busy}
                onClick={() => setEditing(true)}
              >
                Change
              </Button>
              <Button
                look="plain"
                aria-label={`${plan.enabled ? 'Switch off' : 'Switch on'} the plan of ${name}`}
                disabled={busy}
                onClick={() =>
                  change.mutate({ params: { path }, body: { enabled: !plan.enabled } })
                }
              >
                {plan.enabled ? 'Switch off' : 'Switch on'}
              </Button>
            </>
          )}
          {can('backups.delete', place) && (
            <Button
              look="plain"
              aria-label={`Delete the plan of ${name}`}
              disabled={busy}
              onClick={() => remove.mutate({ params: { path } })}
            >
              Delete
            </Button>
          )}
        </>
      }
    >
      <p className="font-medium">{name}</p>
      <p>
        {describe(plan.schedule)} ({plan.time_zone})
      </p>
      <p aria-live="polite">
        <StatusWord
          status={
            plan.enabled ? { word: 'On', look: 'live' } : { word: 'Switched off', look: 'asleep' }
          }
        />
      </p>
      <p className="text-muted">
        {[
          plan.next_run_at && `Next on ${timeText(plan.next_run_at)}`,
          keepText(plan),
          store && `Kept in ${store.name}`,
        ]
          .filter(Boolean)
          .join(' · ')}
      </p>
      <Problem error={change.error ?? remove.error} />
    </Item>
  )
}

const fields = ['service_id', 'store_id', 'schedule', 'time_zone', 'keep_count', 'keep_days']

function PlanForm(props: {
  plan?: BackupPlan
  stores: BackupStore[]
  sources: Map<string, Source>
  close: () => void
}) {
  const { plan, sources, close } = props
  const may = useMayCreate(sources)
  const refresh = useRefresh()
  const [serviceId, setServiceId] = useState(plan ? (plan.service_id ?? '') : (may[0]?.id ?? ''))
  const [storeId, setStoreId] = useState(plan?.store_id)
  const [schedule, setSchedule] = useState<Schedule>(
    plan ? read(plan.schedule) : { every: 'day', time: '03:00' },
  )
  const [zone, setZone] = useState(
    plan?.time_zone ?? new Intl.DateTimeFormat().resolvedOptions().timeZone,
  )
  const [count, setCount] = useState(plan ? String(plan.keep_count ?? '') : '7')
  const [days, setDays] = useState(String(plan?.keep_days ?? ''))

  const team = sources.get(serviceId)?.team_id
  const stores = props.stores.filter((store) => !team || store.team_id === team)
  const store = stores.find(({ id }) => id === storeId) ?? stores[0]

  const onSuccess = async () => {
    await refresh('/backup-plans')
    close()
  }
  const create = api.useMutation('post', '/backup-plans', { onSuccess })
  const change = api.useMutation('patch', '/backup-plans/{id}', { onSuccess })
  const error = create.error ?? change.error

  const submit = () => {
    if (!store) return
    const form = {
      store_id: store.id,
      schedule: write(schedule),
      time_zone: zone.trim(),
      keep_count: limit(count),
      keep_days: limit(days),
    }
    if (!plan) return create.mutate({ body: { service_id: serviceId, ...form } })
    const body = planChanges(plan, form)
    if (Object.keys(body).length === 0) return close()
    change.mutate({ params: { path: { id: plan.id } }, body })
  }

  return (
    <Form
      label={plan ? `Change the plan of ${sourceName(plan.service_id, sources)}` : 'New plan'}
      submit={submit}
    >
      {plan ? (
        <p className="font-medium">{sourceName(plan.service_id, sources)}</p>
      ) : (
        <Select
          label="Database"
          name="service_id"
          value={serviceId}
          error={error}
          onChange={(event) => setServiceId(event.target.value)}
        >
          {may.map((source) => (
            <option key={source.id} value={source.id}>
              {source.label}
            </option>
          ))}
        </Select>
      )}
      <StoreSelect stores={stores} value={store?.id} error={error} choose={setStoreId} />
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
      <Problem error={error} fields={fields} />
      <div className="flex gap-2">
        <Button type="submit" disabled={create.isPending || change.isPending || !store}>
          {plan ? 'Save' : 'Create plan'}
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </Form>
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
