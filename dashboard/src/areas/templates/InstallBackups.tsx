import { Link } from '@tanstack/react-router'
import { useCan } from '../../api/access'
import type { InstallBackups as Chosen } from '../../api/schema'
import { Field, Problem } from '../../ui'
import { Check } from '../../ui/fields'
import { ownZone } from '../../ui/zones'
import { mayPlan, storeFor, useStores } from '../backups/data'
import { StoreSelect } from '../backups/parts'
import { write } from '../backups/schedule'

/** The newest ones that stay. Podnest uses the same number when nobody chooses one. */
const KEEP = 7

/** What the form sends, or nothing if it gets no backups. */
export type Wish = { on: boolean; time: string; storeId: string | undefined }

/** The choice before anybody changes it. */
export const usual: Wish = { on: true, time: '03:00', storeId: undefined }

/** The places of the team, and what an install with this wish sends. */
export function useInstallBackups(
  at: { team_id: string; project_id: string; environment_id: string },
  wish: Wish,
) {
  const stores = useStores()
  const can = useCan()
  // It is offline while it is copied, as with every backup of volumes.
  const may = mayPlan(can, 'create', { ...at, kind: 'template', id: '', name: '', label: '' })
  const own = stores.data?.filter(({ team_id }) => team_id === at.team_id) ?? []
  const store = storeFor(own, wish.storeId)
  const chosen: Chosen | undefined =
    may && store && wish.on
      ? {
          store_id: store.id,
          schedule: write({ every: 'day', time: wish.time }),
          time_zone: ownZone(),
          keep_count: KEEP,
        }
      : undefined
  return { isPending: stores.isPending, error: stores.error, may, stores: own, store, chosen }
}

/** Whether a new service is backed up every day. It says so plainly if it is not. */
export function InstallBackups(props: {
  of: ReturnType<typeof useInstallBackups>
  wish: Wish
  error: unknown
  change: (wish: Wish) => void
}) {
  const { of, wish, error, change } = props
  if (of.isPending) return null
  if (of.error) {
    return (
      <div className="flex flex-col gap-2">
        <p className="text-muted">
          It gets no backups, because the places for them could not be read. Reload the page to try
          again, or make a plan later on its Backups tab.
        </p>
        <Problem error={of.error} />
      </div>
    )
  }
  return (
    <fieldset className="flex flex-col gap-3">
      <legend className="mb-2 font-medium">Backups</legend>
      {!of.may ? (
        <p className="text-muted">
          It gets no backups, because your role does not allow you to plan them here.
        </p>
      ) : !of.store ? (
        <p className="text-muted">
          It gets no backups, because there is no place to keep them yet.{' '}
          <Link to="/backups/stores" className="underline">
            Add a place for backups
          </Link>{' '}
          first, or make a plan later on its Backups tab.
        </p>
      ) : (
        <>
          <Check
            label="Back it up every day"
            hint={
              wish.on
                ? `It is offline while its files are copied. The newest ${KEEP} backups stay. You can change this later.`
                : 'It gets no backups. If its data is lost, nobody can bring it back.'
            }
            checked={wish.on}
            onChange={(event) => change({ ...wish, on: event.target.checked })}
          />
          {wish.on && (
            <>
              <StoreSelect
                stores={of.stores}
                value={of.store.id}
                error={error}
                choose={(storeId) => change({ ...wish, storeId })}
              />
              {of.store.kind === 'local' && (
                <p className="text-muted">
                  This place is on the server itself. If the server is lost, the backups are lost
                  with it.
                </p>
              )}
              <Field
                label="Time of the backup"
                name="schedule"
                type="time"
                required
                value={wish.time}
                error={error}
                hint={`In the time zone ${ownZone()}. Choose an hour with few visitors.`}
                onChange={(event) => change({ ...wish, time: event.target.value })}
              />
            </>
          )}
        </>
      )}
    </fieldset>
  )
}
