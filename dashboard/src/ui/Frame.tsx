import { useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import logo from '../../design/logo/logo-white.svg'
import { api } from '../api/client'
import { areas } from '../areas'
import { Button, Load, Problem } from '.'
import { UndoNotice } from './changes'
import { closeUndo } from './undo'

/** The navigation around every screen, for people who are signed in. */
export function Frame({ children }: { children: ReactNode }) {
  const me = api.useQuery('get', '/me')
  return (
    <div className="flex min-h-dvh flex-col md:flex-row">
      <aside className="flex shrink-0 flex-col gap-6 border-line p-4 max-md:border-b md:w-56 md:border-r">
        <Link to="/projects" className="self-start">
          <img src={logo} alt="Podnest" className="h-7" />
        </Link>
        <Links nav="main" label="Main" />
        <Links nav="settings" label="Settings" />
        {me.data && <Account name={me.data.name} />}
      </aside>
      <main className="mx-auto w-full max-w-5xl p-6">
        <Load query={me}>{() => children}</Load>
      </main>
      {me.data && <UndoNotice />}
    </div>
  )
}

function Links({ nav, label }: { nav: 'main' | 'settings'; label: string }) {
  return (
    <nav aria-label={label} className="flex gap-1 max-md:flex-wrap md:flex-col">
      {areas
        .filter((area) => area.nav === nav)
        .map((area) => (
          <Link
            key={area.path}
            to={area.path}
            className="rounded-sm px-3 py-1.5 text-muted hover:text-text"
            activeProps={{ className: 'bg-selected text-text' }}
          >
            {area.title}
          </Link>
        ))}
    </nav>
  )
}

function Account({ name }: { name: string }) {
  const navigate = useNavigate()
  const queries = useQueryClient()
  const signOut = api.useMutation('post', '/sign-out', {
    onSuccess: async () => {
      await navigate({ to: '/sign-in' })
      // Nothing of this person may stay for the next one.
      queries.clear()
      closeUndo()
    },
  })
  return (
    <div className="flex flex-col items-start gap-2 md:mt-auto">
      <p className="max-w-full truncate text-muted">{name}</p>
      <Button look="plain" disabled={signOut.isPending} onClick={() => signOut.mutate({})}>
        Sign out
      </Button>
      <Problem error={signOut.error} />
    </div>
  )
}
