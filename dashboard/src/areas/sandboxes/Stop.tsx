import { api } from '../../api/client'
import type { Sandbox } from '../../api/schema'
import { Confirm } from '../../ui/changes'
import { useRefreshSandboxes } from './data'

export function Stop({ sandbox, close }: { sandbox: Sandbox; close: () => void }) {
  const refresh = useRefreshSandboxes()
  const stop = api.useMutation('delete', '/sandboxes/{id}', {
    onSuccess: async () => {
      close()
      await refresh()
    },
  })
  return (
    <Confirm
      look="warn"
      title="Stop this sandbox?"
      action="Stop sandbox"
      look="warn"
      pending={stop.isPending}
      error={stop.error}
      onConfirm={() => stop.mutate({ params: { path: { id: sandbox.id } } })}
      close={close}
    >
      <p>All files in it are lost for good. What its commands wrote can still be read for a day.</p>
    </Confirm>
  )
}
