import { useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api } from '../../api/client'
import type { OldLogs } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Meter } from '../../ui/Card'
import { Status } from '../../ui/Status'
import { Window } from '../../ui/Window'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { daysText, size } from './pages'

type Service = { id: string; name: string; kind?: string }
type Props = { service: Service; kept: OldLogs; mayChange: boolean }

/** Whether lines are saved, for how long, and how much room they take. */
export function Keeping({ service, kept, mayChange }: Props) {
  const [open, setOpen] = useState<'settings' | 'delete'>()
  const saved = kept.bytes > 0
  return (
    <>
      <section
        aria-label="Keeping logs"
        className="flex flex-wrap items-center gap-x-8 gap-y-4 rounded-lg border border-line bg-raised p-5 shadow-card"
      >
        <div className="flex min-w-64 flex-1 flex-col gap-1">
          <div className="flex flex-wrap items-center gap-3">
            <h2 className="font-medium">
              {kept.on ? `Kept for ${daysText(kept.days)}` : 'Keep logs and search them later'}
            </h2>
            {kept.on ? (
              <Status look={kept.disk_full ? 'failed' : 'live'}>
                {kept.disk_full ? 'Disk almost full' : 'On'}
              </Status>
            ) : (
              <Status look="asleep">Off</Status>
            )}
          </div>
          <p className="text-muted">
            {kept.on
              ? 'Also what earlier versions wrote. The values of secrets are taken out before.'
              : `Docker forgets the log of a version when it is removed. Switched on, Podnest saves the lines on your server for up to ${daysText(kept.most_days)}, and at most ${size(kept.most_bytes)}.`}
          </p>
          {kept.on && kept.disk_full && (
            <p className="text-failed">
              Nothing more is saved until more than 2 GB are free on the server.
            </p>
          )}
          {!kept.on && saved && (
            <p className="text-muted">
              What was saved before stays until it is {daysText(kept.days)} old.
            </p>
          )}
        </div>
        {(kept.on || saved) && (
          <div className="w-48 max-md:w-full">
            <Meter
              label="Saved"
              part={kept.bytes / kept.most_bytes}
              text={`${size(kept.bytes)} of ${size(kept.most_bytes)}`}
            />
          </div>
        )}
        {mayChange && (
          <div className="flex flex-wrap gap-2">
            {saved && (
              <Button look="danger-soft" onClick={() => setOpen('delete')}>
                Delete saved lines
              </Button>
            )}
            <Button look={kept.on ? 'plain' : 'go'} onClick={() => setOpen('settings')}>
              {kept.on ? 'Change' : 'Keep logs'}
            </Button>
          </div>
        )}
      </section>
      {open === 'settings' && (
        <Settings service={service} kept={kept} close={() => setOpen(undefined)} />
      )}
      {open === 'delete' && <Delete service={service} close={() => setOpen(undefined)} />}
    </>
  )
}

const DAYS = [1, 3, 7, 14, 30]

function useSaved() {
  const queries = useQueryClient()
  return async () => {
    await Promise.all(
      ['/services/{id}/old-logs', '/services/{id}/old-logs/lines'].map((path) =>
        queries.invalidateQueries({ queryKey: ['get', path] }),
      ),
    )
  }
}

function Settings({
  service,
  kept,
  close,
}: {
  service: Service
  kept: OldLogs
  close: () => void
}) {
  const [days, setDays] = useState(kept.days)
  const refresh = useSaved()
  const change = api.useMutation('put', '/services/{id}/old-logs', {
    onSuccess: async (answer, { body }) => {
      const what = body.on ? `kept for ${daysText(body.days)}` : 'no longer kept'
      offerUndo(`The logs of ${service.name} are ${what}.`, answer)
      close()
      await refresh()
    },
  })
  const save = (on: boolean) =>
    change.mutate({ params: { path: { id: service.id } }, body: { on, days } })
  // Another number can come from the API.
  const choices = [...new Set([...DAYS, kept.days])]
    .filter((one) => one <= kept.most_days)
    .toSorted((a, b) => a - b)
  return (
    <Window title={`Keep the logs of ${service.name}`} close={close}>
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          save(true)
        }}
      >
        <Select
          label="Keep lines for"
          name="days"
          value={days}
          error={change.error}
          onChange={(event) => setDays(Number(event.target.value))}
          hint={
            days < kept.days && kept.bytes > 0
              ? `Lines older than ${daysText(days)} are deleted, and undo does not bring them back.`
              : `The oldest lines go earlier if they take more than ${size(kept.most_bytes)}.`
          }
        >
          {choices.map((one) => (
            <option key={one} value={one}>
              {daysText(one)}
            </option>
          ))}
        </Select>
        {!kept.on && (
          <p className="text-muted">
            Everything that {service.name} writes to its log is saved on your server, also data of
            visitors if it writes any.
          </p>
        )}
        <Problem error={change.error} fields={['days']} />
        <div className="flex flex-wrap justify-end gap-2">
          {kept.on && (
            <Button look="warn-soft" disabled={change.isPending} onClick={() => save(false)}>
              Switch off
            </Button>
          )}
          <Button type="submit" look={kept.on ? 'main' : 'go'} disabled={change.isPending}>
            {kept.on ? 'Save' : 'Keep logs'}
          </Button>
        </div>
      </form>
    </Window>
  )
}

function Delete({ service, close }: { service: Service; close: () => void }) {
  const refresh = useSaved()
  const clear = api.useMutation('delete', '/services/{id}/old-logs', {
    onSuccess: async () => {
      close()
      await refresh()
    },
  })
  return (
    <Confirm
      title={`Delete the saved lines of ${service.name}?`}
      action="Delete saved lines"
      look="danger"
      pending={clear.isPending}
      error={clear.error}
      onConfirm={() => clear.mutate({ params: { path: { id: service.id } } })}
      close={close}
    >
      <p>All older lines are gone for good. The live log stays as it is.</p>
    </Confirm>
  )
}
