import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Deploy, Project, Service } from '../../api/schema'
import { Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { sizeText, timeText } from '../backups/words'
import { useRefresh } from '../projects/data'

/** What the API says about the data, if the database goes back too. */
type Data = { database?: string; data_from?: number; size_bytes?: number | null }

type Props = {
  deploy: Deploy
  service: Service
  project: Project
  onBack: (withDatabase: boolean) => void
  close: () => void
}

/** Asks before an earlier version goes live, and shows first what is lost with its database. */
export function GoBack({ deploy, service, project, onBack, close }: Props) {
  const refresh = useRefresh()
  const can = useCan()
  const [withDatabase, setWithDatabase] = useState(false)
  const path = { id: deploy.id }
  const body = withDatabase ? { with_database: true } : {}
  const plan = api.useQuery(
    'post',
    '/deploys/{id}/rollback',
    { params: { path, query: { plan: true } }, body },
    // What is lost can change, so it is never shown from before.
    { retry: false, gcTime: 0, staleTime: 0, refetchOnWindowFocus: false },
  )
  const found = plan.data && 'change' in plan.data ? plan.data.change : undefined
  const back = api.useMutation('post', '/deploys/{id}/rollback', {
    onSuccess: async () => {
      close()
      onBack(withDatabase)
      await refresh()
    },
  })
  const { database, data_from: from, size_bytes: size } = (found?.after ?? {}) as Data
  // Nobody may replace data without having seen what is lost.
  const unseen = withDatabase && (plan.isFetching || from === undefined)
  return (
    <Confirm
      look={withDatabase ? 'danger' : 'warn'}
      title={`Go back to deploy ${deploy.number} of ${service.name}?`}
      action={withDatabase ? 'Go back and replace the data' : 'Go back'}
      pending={back.isPending || unseen}
      error={back.error}
      onConfirm={() => back.mutate({ params: { path }, body })}
      close={close}
    >
      <p>
        {!withDatabase && 'Visitors will see it as soon as it answers. '}
        It uses the env vars it was built with.
      </p>
      {can('backups.restore', { ...service, team_id: project.team_id }) && (
        <Check
          label="Bring the database back too"
          hint="To the data from the time of this version."
          checked={withDatabase}
          disabled={back.isPending}
          onChange={(event) => {
            back.reset()
            setWithDatabase(event.target.checked)
          }}
        />
      )}
      <div aria-live="polite" className="flex flex-col gap-2">
        {withDatabase && plan.isFetching && <p className="text-muted">Looking for the data…</p>}
        {withDatabase && !plan.isFetching && <Problem error={plan.error} />}
        {!plan.isFetching && from !== undefined && (
          <p className="font-medium wrap-anywhere">
            {database} gets its data from {timeText(from)}
            {size != null && ` (${sizeText(size)})`}. What was saved later is lost.
          </p>
        )}
        {!plan.isFetching && found && (
          <ul className="flex list-disc flex-col gap-1 pl-5 wrap-anywhere">
            {found.warnings.map((warning) => (
              <li key={warning}>{warning}</li>
            ))}
          </ul>
        )}
      </div>
    </Confirm>
  )
}
