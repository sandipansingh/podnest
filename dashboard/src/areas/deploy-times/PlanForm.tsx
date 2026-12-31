import { useState } from 'react'
import { api } from '../../api/client'
import type { ReadDeployTimes, Service } from '../../api/schema'
import { Field } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'
import { localInput, moment, nextNight, ownZone, timeOf } from './times'

export function PlanForm(props: { app: Service; times: ReadDeployTimes; close: () => void }) {
  const { app, times, close } = props
  const refresh = useRefresh()
  const old = times.planned
  const [first] = useState(() =>
    localInput(old && !old.error ? old.at : (times.opens_at ?? nextNight(Date.now()))),
  )
  const plan = api.useMutation('post', '/services/{id}/planned-deploy', {
    onSuccess: async (answer, { body }) => {
      offerUndo(`A deploy is planned for ${moment(body.at)}.`, answer)
      close()
      await refresh()
    },
  })
  const send = (form: FormData) => {
    const at = timeOf(String(form.get('at')))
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
      <Field
        label="When"
        name="at"
        type="datetime-local"
        required
        defaultValue={first}
        error={plan.error}
        hint={`On your clock, ${ownZone()}.`}
      />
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
