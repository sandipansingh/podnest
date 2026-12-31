import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { AppSettings } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useRefresh } from './data'

/** An app that is saved, and where it is. */
export type SavedApp = { id: string; team_id: string; project_id: string; environment_id: string }

type Props = {
  settings: Partial<AppSettings>
  /** A new app has none yet. */
  app?: SavedApp | undefined
}

/** Lets Podnest bring the version before back when a new one gives visitors errors. */
export function UndoOnErrors({ settings, app }: Props) {
  const [on, setOn] = useState(settings.undo_on_errors ?? false)
  return (
    <div className="flex flex-col gap-3">
      <Check
        label="Go back by itself when visitors get errors"
        name="undo_on_errors"
        checked={on}
        onChange={(event) => setOn(event.target.checked)}
        hint="Podnest watches each new version for its first 10 minutes. If clearly more visitors get server errors than before, the version before goes live again. It never does this if the new version changed the database. Podnest knows only a database that it runs in the same environment. With another one, leave this off if new versions change its structure."
      />
      {on &&
        (app ? (
          <RequestLog app={app} />
        ) : (
          <p className="pl-6 text-muted">
            It needs the request log of the app. Once the app is created, its settings say whether
            that is on.
          </p>
        ))}
    </div>
  )
}

/** Without the request log, Podnest does not see the errors. */
function RequestLog({ app }: { app: SavedApp }) {
  const params = { path: { id: app.id } }
  const log = api.useQuery('get', '/services/{id}/request-logs', { params })
  const refresh = useRefresh()
  const mayChange = useCan()('services.update', app)
  const change = api.useMutation('put', '/services/{id}/request-logs', {
    onSuccess: async (answer) => {
      offerUndo('The request log was switched on.', answer)
      await refresh()
    },
  })
  const off = (
    <div className="flex flex-col items-start gap-2 pl-6">
      <p>The request log of this app is off, so Podnest cannot see errors and never goes back.</p>
      {mayChange && (
        <Button
          type="button"
          look="plain"
          disabled={change.isPending}
          onClick={() => change.mutate({ params, body: { on: true } })}
        >
          Switch the request log on
        </Button>
      )}
      <Problem error={change.error} />
    </div>
  )
  return <Load query={log}>{(state) => (state.on ? null : off)}</Load>
}
