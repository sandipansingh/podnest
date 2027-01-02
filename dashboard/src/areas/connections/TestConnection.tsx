import { useEffect } from 'react'
import { api } from '../../api/client'
import type { Connection } from '../../api/schema'
import { Button, Load } from '../../ui'
import { Status } from '../../ui/Status'
import { Window } from '../../ui/Window'
import { useRefresh } from '../projects/data'

/** Asks the provider now whether it accepts the saved access. */
export function TestConnection({
  connection,
  close,
}: {
  connection: Connection
  close: () => void
}) {
  const refresh = useRefresh()
  const test = api.useQuery(
    'get',
    '/connections/{id}/test',
    { params: { path: { id: connection.id } } },
    // An answer from before says nothing about now.
    { retry: false, gcTime: 0, staleTime: Infinity, refetchOnWindowFocus: false },
  )
  const { isSuccess } = test
  // The list shows the new status.
  useEffect(() => {
    if (isSuccess) void refresh()
  }, [isSuccess, refresh])
  return (
    <Window title={`Test ${connection.name}`} close={close}>
      <div aria-live="polite" className="flex flex-col items-start gap-3">
        <Load query={test}>
          {({ ok, problem }) => (
            <>
              <Status look={ok ? 'live' : 'failed'}>{ok ? 'Works' : 'Does not work'}</Status>
              <p className="wrap-anywhere">
                {problem ?? 'The provider accepted the saved access.'}
              </p>
            </>
          )}
        </Load>
      </div>
      <div className="flex justify-end pt-5">
        <Button look="plain" onClick={close}>
          Close
        </Button>
      </div>
    </Window>
  )
}
