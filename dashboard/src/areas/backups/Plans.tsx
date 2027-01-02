import { Pencil, Plus, Power, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { BackupPlan, BackupStore } from '../../api/schema'
import { Button, Load, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { Table } from '../../ui/Table'
import { IconButton, Named, time } from '../teams/parts'
import {
  only,
  podnestOf,
  type Source,
  sourceName,
  useMayCreate,
  usePlans,
  mayPlan,
  useRefresh,
  useSources,
  useStores,
} from './data'
import { SourceTile, Tabs } from './parts'
import { PlanForm } from './PlanForm'
import { describe } from './schedule'
import { useTeams } from './teams'
import { keepText, leftOutText, nextText } from './words'

export default function Plans() {
  const plans = usePlans()
  const stores = useStores()
  const sources = useSources()
  const may = useMayCreate(sources.data)
  const [adding, setAdding] = useState(false)
  const ready = plans.data && stores.data && sources.data && may.length > 0
  return (
    <Screen
      title="Backup plans"
      about="What is backed up by itself, how often, and how long it is kept."
      actions={
        ready && (
          <Button onClick={() => setAdding(true)}>
            <Plus size={16} />
            New plan
          </Button>
        )
      }
    >
      <Tabs />
      <Load query={plans}>
        {(items) => (
          <Load query={stores}>
            {(places) => (
              <Load query={sources}>
                {(found) => <PlanTable plans={items} stores={places} sources={found} />}
              </Load>
            )}
          </Load>
        )}
      </Load>
      {adding && stores.data && sources.data && (
        <PlanForm stores={stores.data} sources={sources.data} close={() => setAdding(false)} />
      )}
    </Screen>
  )
}

function PlanTable(props: {
  plans: BackupPlan[]
  stores: BackupStore[]
  sources: Map<string, Source>
}) {
  const { plans, stores, sources } = props
  const [editing, setEditing] = useState<BackupPlan>()
  const can = useCan()
  const podnest = podnestOf(useTeams())
  const refresh = useRefresh()
  const now = useNow()
  const change = api.useMutation('patch', '/backup-plans/{id}', {
    onSuccess: () => refresh('/backup-plans'),
  })
  const remove = api.useMutation('delete', '/backup-plans/{id}', {
    onSuccess: async (answer, { params }) => {
      const plan = plans.find(({ id }) => id === params.path.id)
      const name = plan ? sourceName(plan, sources) : 'it'
      offerUndo(`The backup plan of ${name} was deleted. Its backups stay.`, answer)
      await refresh('/backup-plans')
    },
  })
  const busy = change.isPending || remove.isPending
  const storeOf = (plan: BackupPlan) => stores.find(({ id }) => id === plan.store_id)
  const nameOf = (plan: BackupPlan) => sourceName(plan, sources)
  const placeOf = (plan: BackupPlan) => {
    if (!plan.service_id) return podnest
    const source = sources.get(plan.service_id)
    return source ? only(source, plan.part) : { team_id: storeOf(plan)?.team_id ?? '' }
  }
  return (
    <>
      <Problem error={change.error ?? remove.error} />
      <Table
        label="Backup plans"
        rows={plans}
        id={({ id }) => id}
        empty="There are no plans yet, so nothing is backed up by itself."
        columns={[
          {
            title: 'What',
            cell: (plan) => (
              <Named
                icon={
                  <SourceTile
                    source={sources.get(plan.service_id ?? '')}
                    podnest={!plan.service_id}
                  />
                }
                about={`${describe(plan.schedule)} (${plan.time_zone})`}
              >
                {nameOf(plan)}
                {leftOutText(plan.left_out) && (
                  <span className="block font-normal text-warn wrap-anywhere">
                    {leftOutText(plan.left_out)}
                  </span>
                )}
              </Named>
            ),
          },
          {
            title: 'Next backup',
            wideOnly: true,
            cell: ({ next_run_at: at }) =>
              at ? (
                <time dateTime={new Date(at).toISOString()} title={time(at)}>
                  {nextText(at, now)}
                </time>
              ) : (
                <span className="text-muted">–</span>
              ),
          },
          {
            title: 'Keeps',
            wideOnly: true,
            cell: (plan) => (
              <span className="inline-block first-letter:uppercase">
                {keepText(plan).replace('Keeps ', '')}
              </span>
            ),
          },
          { title: 'Kept in', wideOnly: true, cell: (plan) => storeOf(plan)?.name ?? '–' },
          {
            title: 'Status',
            cell: ({ enabled }) => (
              <Status look={enabled ? 'live' : 'asleep'}>{enabled ? 'On' : 'Switched off'}</Status>
            ),
          },
        ]}
        actions={(plan) => {
          const [name, path] = [nameOf(plan), { id: plan.id }]
          return (
            <>
              {mayPlan(can, 'update', placeOf(plan)) && (
                <>
                  <IconButton
                    icon={Pencil}
                    label={`Change the plan of ${name}`}
                    disabled={busy}
                    onClick={() => setEditing(plan)}
                  />
                  <IconButton
                    look={plan.enabled ? 'warn-soft' : 'go-soft'}
                    icon={Power}
                    label={`${plan.enabled ? 'Switch off' : 'Switch on'} the plan of ${name}`}
                    disabled={busy}
                    onClick={() =>
                      change.mutate({ params: { path }, body: { enabled: !plan.enabled } })
                    }
                  />
                </>
              )}
              {can('backups.delete', placeOf(plan)) && (
                <IconButton
                  look="danger-soft"
                  icon={Trash2}
                  label={`Delete the plan of ${name}`}
                  disabled={busy}
                  onClick={() => remove.mutate({ params: { path } })}
                />
              )}
            </>
          )
        }}
      />
      {editing && (
        <PlanForm
          plan={editing}
          stores={stores}
          sources={new Map([...sources, [podnest.id, podnest]])}
          close={() => setEditing(undefined)}
        />
      )}
    </>
  )
}
