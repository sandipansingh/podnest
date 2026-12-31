import { Upload } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, Load } from '../../ui'
import type { Service } from '../../api/schema'
import type { Database } from '../databases/data'
import { Copies } from './Copies'
import { LoadFile } from './LoadFile'
import { mayLoad, mayPlan, type Source, useBackups, usePlans, useSources, useStores } from './data'
import { BackUpButton, BackUpNow, NextBar } from './parts'
import { PlanForm } from './PlanForm'
import { nextPlan } from './words'

/** The backups of one database, as a tab on its page. */
export const DatabaseBackups = ({ database }: { database: Database }) => (
  <ServiceBackups id={database.id} empty="There is no backup of this database yet." />
)

/** The backups of the volumes of an app, a Compose project or a one-click service. */
export function AppBackups({ app: { id } }: { app: Service }) {
  const volumes = api.useQuery('get', '/services/{id}/volumes', { params: { path: { id } } })
  const none = volumes.data?.items.every(({ kind }) => kind !== 'volume')
  return (
    <ServiceBackups
      id={id}
      empty={
        none
          ? 'It has no volumes, so there are no files to back up.'
          : 'There is no backup of its volumes yet.'
      }
      nothing={none}
    />
  )
}

function ServiceBackups(props: { id: string; empty: string; nothing?: boolean | undefined }) {
  const { id, empty, nothing } = props
  const backups = useBackups(id)
  const plans = usePlans()
  const stores = useStores()
  const sources = useSources()
  const can = useCan()
  const [open, setOpen] = useState<'now' | 'plan' | 'file'>()
  const own = plans.data?.filter(({ service_id }) => service_id === id) ?? []
  const plan = nextPlan(own) ?? own[0]
  const source: Source | undefined = sources.data?.get(id)
  const close = () => setOpen(undefined)
  const ready = stores.data && source
  return (
    <>
      {plans.data && (!nothing || own.length > 0) && (
        <NextBar plans={own}>
          {ready && mayPlan(can, plan ? 'update' : 'create', source) && (
            <Button look="plain" onClick={() => setOpen('plan')}>
              {plan ? 'Edit plan' : 'Make a plan'}
            </Button>
          )}
          {ready && mayLoad(can, source) && (
            <Button look="plain" onClick={() => setOpen('file')}>
              <Upload size={16} />
              Load a file
            </Button>
          )}
          {ready && !nothing && mayPlan(can, 'create', source) && (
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
            empty={empty}
          />
        )}
      </Load>
      {ready && open === 'now' && (
        <BackUpNow only={source} sources={[]} stores={stores.data} close={close} />
      )}
      {ready && open === 'file' && <LoadFile source={source} stores={stores.data} close={close} />}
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
