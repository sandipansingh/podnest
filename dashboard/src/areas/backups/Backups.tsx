import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { buttonLook, Load, Screen } from '../../ui'
import { Filter } from '../teams/parts'
import { Copies } from './Copies'
import { useBackups, useMayCreate, usePlans, useSources, useStores } from './data'
import { BackUpButton, BackUpNow, NextBar, Tabs } from './parts'
import { Recovery } from './Recovery'

export default function Backups() {
  const [only, setOnly] = useState('')
  const backups = useBackups(only || undefined)
  const plans = usePlans()
  const stores = useStores()
  const sources = useSources()
  const may = useMayCreate(sources.data)
  const can = useCan()
  const [adding, setAdding] = useState(false)
  // Until the server can do it, there is nothing to press.
  const ready = backups.data && stores.data && sources.data && may.length > 0
  const databases = [...(sources.data?.values() ?? [])].filter(({ kind }) => kind === 'database')
  return (
    <Screen
      title="Backups"
      about="Copies of your databases and of Podnest itself, checked by restoring them once."
      actions={ready && <BackUpButton onClick={() => setAdding(true)} />}
    >
      <Tabs />
      {plans.data && sources.data && (
        <NextBar plans={plans.data} sources={sources.data}>
          {can('backups.update') && (
            <Link to="/backups/plans" className={buttonLook('plain')}>
              {plans.data.length > 0 ? 'Edit schedules' : 'Make a plan'}
            </Link>
          )}
        </NextBar>
      )}
      <Recovery />
      {databases.length > 1 && (
        <div className="flex">
          <Filter
            label="Which backups"
            value={only}
            onChange={(event) => setOnly(event.target.value)}
          >
            <option value="">All backups</option>
            {databases.map(({ id, label }) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </Filter>
        </div>
      )}
      <Load query={sources}>
        {(found) => (
          <Copies
            backups={backups}
            sources={found}
            stores={stores.data ?? []}
            empty={only ? 'There is no backup of it yet.' : 'There are no backups yet.'}
          />
        )}
      </Load>
      {adding && stores.data && (
        <BackUpNow stores={stores.data} sources={may} close={() => setAdding(false)} />
      )}
    </Screen>
  )
}
