import { useState } from 'react'
import { useCan } from '../../api/access'
import { Button, Load } from '../../ui'
import type { Database, Place } from '../databases/data'
import { Copies } from './Copies'
import { type Source, useBackups, usePlans, useSources, useStores } from './data'
import { BackUpButton, BackUpNow, NextBar } from './parts'
import { PlanForm } from './PlanForm'
import { nextPlan } from './words'

/** The backups of one database, as a tab on its page. */
export default function DatabaseBackups({
  database: { id },
}: {
  database: Database
  place: Place | undefined
}) {
  const backups = useBackups(id)
  const plans = usePlans()
  const stores = useStores()
  const sources = useSources()
  const can = useCan()
  const [open, setOpen] = useState<'now' | 'plan'>()
  const own = plans.data?.filter(({ service_id }) => service_id === id) ?? []
  const plan = nextPlan(own) ?? own[0]
  const source: Source | undefined = sources.data?.get(id)
  const close = () => setOpen(undefined)
  const ready = stores.data && source
  return (
    <>
      {plans.data && (
        <NextBar plans={own}>
          {ready && can(plan ? 'backups.update' : 'backups.create', source) && (
            <Button look="plain" onClick={() => setOpen('plan')}>
              {plan ? 'Edit schedule' : 'Make a schedule'}
            </Button>
          )}
          {ready && can('backups.create', source) && (
            <BackUpButton onClick={() => setOpen('now')} />
          )}
        </NextBar>
      )}
      <Load query={sources}>
        {(found) => (
          <Copies
            ofOne
            backups={backups}
            sources={found}
            stores={stores.data ?? []}
            empty="There is no backup of this database yet."
          />
        )}
      </Load>
      {ready && open === 'now' && (
        <BackUpNow only={source} sources={[]} stores={stores.data} close={close} />
      )}
      {ready && open === 'plan' && sources.data && (
        <PlanForm
          {...(plan ? { plan } : { only: source })}
          stores={stores.data}
          sources={sources.data}
          close={close}
        />
      )}
    </>
  )
}
