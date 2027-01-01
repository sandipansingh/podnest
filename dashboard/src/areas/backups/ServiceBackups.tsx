import { Link } from '@tanstack/react-router'
import { Upload } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import { Button, buttonLook, Load } from '../../ui'
import type { Service } from '../../api/schema'
import type { Database } from '../databases/data'
import { Copies } from './Copies'
import {
  mayLoad,
  mayPlan,
  only,
  type Source,
  useBackups,
  useDatabases,
  usePlans,
  useSources,
  useStores,
} from './data'
import { LoadFile } from './LoadFile'
import { BackUpButton, BackUpNow, NextBar } from './parts'
import { PlanForm } from './PlanForm'
import { nextPlan } from './words'

/** The backups of one database, as a tab on its page. */
export const DatabaseBackups = ({ database }: { database: Database }) => (
  <ServiceBackups id={database.id} empty="There is no backup of this database yet." />
)

/** The backups of the volumes of an app, a Compose project or a one-click service. */
export function AppBackups({ app }: { app: Service }) {
  const { id } = app
  const databases = useDatabases(app)
  const volumes = api.useQuery('get', '/services/{id}/volumes', { params: { path: { id } } })
  const none = volumes.data?.items.every(({ kind }) => kind !== 'volume')
  return (
    <ServiceBackups
      id={id}
      empty={
        databases.length > 0
          ? 'There is no backup of it yet.'
          : none
            ? 'It has no volumes, so there are no files to back up.'
            : 'There is no backup of its volumes yet.'
      }
      nothing={none && databases.length === 0}
      hasDatabases={databases.length > 0}
    />
  )
}

function ServiceBackups(props: {
  id: string
  empty: string
  nothing?: boolean | undefined
  /** Databases inside, each with plans of its own. */
  hasDatabases?: boolean
}) {
  const { id, empty, nothing, hasDatabases } = props
  const backups = useBackups(id)
  const plans = usePlans()
  const stores = useStores()
  const sources = useSources()
  const can = useCan()
  const [open, setOpen] = useState<'now' | 'plan' | 'edit' | 'file'>()
  const own = plans.data?.filter(({ service_id }) => service_id === id) ?? []
  const plan = nextPlan(own) ?? own[0]
  const source: Source | undefined = sources.data?.get(id)
  // One of its databases can be copied without a stop, so that takes fewer rights.
  const part = hasDatabases && source ? only(source, 'database') : source
  const makes = own.length === 0 || hasDatabases
  const close = () => setOpen(undefined)
  const ready = stores.data && source
  return (
    <>
      {plans.data && (!nothing || own.length > 0) && (
        <NextBar plans={own} {...(hasDatabases && sources.data && { sources: sources.data })}>
          {ready && own.length > 1 && hasDatabases && (
            <Link to="/backups/plans" className={buttonLook('plain')}>
              All plans
            </Link>
          )}
          {ready && plan && !(own.length > 1 && hasDatabases) && (
            <EditPlan source={only(source, plan.part)} onClick={() => setOpen('edit')} />
          )}
          {ready && part && makes && !nothing && mayPlan(can, 'create', part) && (
            <Button look="plain" onClick={() => setOpen('plan')}>
              Make a plan
            </Button>
          )}
          {ready && part && mayLoad(can, part) && (
            <Button look="plain" onClick={() => setOpen('file')}>
              <Upload size={16} />
              Load a file
            </Button>
          )}
          {ready && part && !nothing && mayPlan(can, 'create', part) && (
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
      {ready && (open === 'plan' || open === 'edit') && sources.data && (
        <PlanForm
          {...(open === 'edit' && plan ? { plan } : { only: source })}
          stores={stores.data}
          sources={sources.data}
          close={close}
        />
      )}
    </>
  )
}

function EditPlan({ source, onClick }: { source: Source; onClick: () => void }) {
  return (
    mayPlan(useCan(), 'update', source) && (
      <Button look="plain" onClick={onClick}>
        Edit plan
      </Button>
    )
  )
}
