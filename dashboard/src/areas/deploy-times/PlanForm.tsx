import { useState } from 'react'
import { api } from '../../api/client'
import type { ReadDeployTimes, Service } from '../../api/schema'
import { Field } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { DayField } from '../../ui/DayField'
import { ownZone } from '../../ui/zones'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'
import { localInput, moment, nextNight, timeOf } from './times'

export function PlanForm(props: { app: Service; times: ReadDeployTimes; close: () => void }) {
  const { app, times, close } = props
  const refresh = useRefresh()
  const old = times.planned
  const [first] = useState(() =>
    localInput(old && !old.error ? old.at : (times.opens_at ?? nextNight(Date.now()))),
  )
  const [day, setDay] = useState(first.slice(0, 10))
  const [today] = useState(() => localInput(Date.now()).slice(0, 10))
  const plan = api.useMutation('post', '/services/{id}/planned-deploy', {
    onSuccess: async (answer, { body }) => {
      offerUndo(`A deploy is planned for ${moment(body.at)}.`, answer)
      close()
      await refresh()
    },
  })
  const send = (form: FormData) => {
    const at = timeOf(`${day}T${String(form.get('at'))}`)
    if (at === undefined) return
    const commit_sha = String(form.get('commit_sha') ?? '').trim() || undefined
    plan.mutate({ params: { path: { id: app.id } }, body: { at, commit_sha } })
  }
  const kind = app.source?.kind
  return (
    <FormWindow
      title={`Plan a deploy of ${app.name}`}
      action="Plan it"
      pending={plan.isPending}
      error={plan.error}
      fields={['at', 'commit_sha']}
      send={send}
      close={close}
    >
      <div className="grid grid-cols-2 items-start gap-4">
        <div className="flex flex-col gap-2 [&_button[aria-haspopup]]:h-10">
          <span className="font-medium">Day</span>
          <DayField
            label="Day"
            value={day}
            min={today}
            choose={(chosen) => setDay(chosen || first.slice(0, 10))}
          />
        </div>
        <Field
          label="Time"
          name="at"
          type="time"
          required
          defaultValue={first.slice(11)}
          error={plan.error}
          hint={`On your clock, ${ownZone()}.`}
        />
      </div>
      {kind !== 'upload' && kind !== 'image' && (
        <Field
          label="Commit"
          name="commit_sha"
          defaultValue={old?.commit_sha ?? ''}
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="The newest one"
          error={plan.error}
          hint="Empty means the newest one at that time."
        />
      )}
    </FormWindow>
  )
}
