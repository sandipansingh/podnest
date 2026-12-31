import { useMutation } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { Rocket } from 'lucide-react'
import { useState } from 'react'
import type { Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { useRefresh } from '../projects/data'
import { DropFiles, type Ready } from './DropFiles'
import { sendFiles } from './send'

/** Deploys other files to an app that gets them from a computer. */
export function NewFiles({ app }: { app: Service }) {
  const [ready, setReady] = useState<Ready>()
  const [part, setPart] = useState(0)
  const refresh = useRefresh()
  const navigate = useNavigate()
  const send = useMutation({
    mutationFn: ({ files }: Ready) => {
      setPart(0)
      return sendFiles(app.id, files, setPart)
    },
    onSuccess: () => void refresh(),
  })
  // Given to `mutate`, so that nobody who has left this page is taken away from another one.
  const open = (deployId: string) =>
    void navigate({ to: '/deploys/$deployId', params: { deployId } })
  return (
    <section aria-label="Deploy new files" className="flex flex-col gap-4">
      <DropFiles
        ready={ready}
        change={(next) => {
          setReady(next)
          send.reset()
        }}
        part={send.isPending ? part : undefined}
      />
      {ready && (
        <Button
          look="go-soft"
          className="self-start"
          disabled={send.isPending}
          onClick={() => send.mutate(ready, { onSuccess: open })}
        >
          <Rocket size={16} />
          Deploy these files
        </Button>
      )}
      <Problem error={send.error} />
    </section>
  )
}
