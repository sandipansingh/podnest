import { useMutation } from '@tanstack/react-query'
import { LifeBuoy } from 'lucide-react'
import { useState } from 'react'
import { api, client, codeOf } from '../../api/client'
import { Button, Problem } from '../../ui'
import { closeUndo } from '../../ui/undo'
import { Window } from '../../ui/Window'
import { AskAgain, useAgain } from '../account/again'
import { useRefresh } from '../projects/data'
import { Copy, IconButton } from './parts'
import type { Person } from './people'

/** For the Owner of the install: helps somebody who cannot sign in any more. */
export function Help({ person }: { person: Person }) {
  const me = api.useQuery('get', '/me')
  const [open, setOpen] = useState(false)
  if (!me.data) return null
  return (
    <>
      <IconButton
        icon={LifeBuoy}
        label={`Help ${person.name} to sign in`}
        onClick={() => setOpen(true)}
      />
      {open && (
        <AskAgain me={me.data} why="this opens somebody else's account">
          <Ways person={person} close={() => setOpen(false)} />
        </AskAgain>
      )}
    </>
  )
}

function Ways({ person, close }: { person: Person; close: () => void }) {
  const again = useAgain()
  const refresh = useRefresh()
  const params = { path: { user_id: person.user_id } }
  const link = useMutation({
    gcTime: 0,
    mutationFn: async () =>
      (await again(() => client.POST('/people/{user_id}/password-link', { params }))).data!,
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  const phone = useMutation({
    mutationFn: () => again(() => client.POST('/people/{user_id}/reset-two-factor', { params })),
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  const made = link.data && 'url' in link.data ? link.data.url : undefined
  const error = link.error ?? phone.error
  const pending = link.isPending || phone.isPending
  return (
    <Window title={`Help ${person.name} to sign in`} close={close}>
      {made ? (
        <>
          <p className="wrap-anywhere">
            Send this link to {person.name} in a way that nobody else can read. They choose a new
            password with it. It works once, for a day, and is shown only now.
          </p>
          {/* Without a domain, as on a developer's machine, it is only the path. */}
          <Copy label="Link for a new password" text={new URL(made, window.location.origin).href} />
        </>
      ) : phone.isSuccess ? (
        <p aria-live="polite">
          The codes and passkeys of {person.name} are gone. They sign in with their password, and
          can set up new ones.
        </p>
      ) : (
        <>
          <p>Only do this if you are sure that {person.name} asked you for it.</p>
          <div className="flex flex-col items-start gap-2">
            <p className="font-medium">They forgot their password</p>
            <Button look="warn-soft" disabled={pending} onClick={() => link.mutate()}>
              Make a link for a new password
            </Button>
          </div>
          <div className="flex flex-col items-start gap-2">
            <p className="font-medium">They lost their phone or security key</p>
            <p className="text-muted">
              It switches off their two-factor codes, removes their passkeys and signs them out
              everywhere.
            </p>
            <Button look="danger-soft" disabled={pending} onClick={() => phone.mutate()}>
              Remove codes and passkeys
            </Button>
          </div>
          {codeOf(error) === 'not_found' ? (
            <p role="alert">
              {person.name} is also in a team that you do not own. Use podnest-admin on the server.
            </p>
          ) : (
            <Problem error={error} />
          )}
        </>
      )}
      <Button look="plain" className="self-end" onClick={close}>
        Close
      </Button>
    </Window>
  )
}
