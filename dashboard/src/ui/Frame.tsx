import { useQueryClient } from '@tanstack/react-query'
import { Link, useLocation, useNavigate } from '@tanstack/react-router'
import { ArrowLeft, type LucideIcon, Menu, Settings, X } from 'lucide-react'
import { type ReactNode, useMemo, useState } from 'react'
import { api } from '../api/client'
import { type Area, areas } from '../areas'
import { Load, Problem } from '.'
import { Logo } from './branding'
import { UndoNotice } from './changes'
import { Bar } from './Trail'
import { closeUndo } from './undo'

const linked = (nav: Area['nav']) => areas.filter((area) => area.nav === nav)
const settings = linked('settings')
const isIn = (area: Area, path: string) => path === area.path || path.startsWith(`${area.path}/`)

/** The navigation around every screen, for people who are signed in. */
export function Frame({ children }: { children: ReactNode }) {
  const me = api.useQuery('get', '/me')
  const path = useLocation({ select: (location) => location.pathname })
  const inSettings = settings.some((area) => isIn(area, path))
  // Only a phone hides the menu.
  const [openOn, setOpenOn] = useState<string>()
  const open = openOn === path
  const [trail, setTrail] = useState<HTMLElement | null>(null)
  const [title, setTitle] = useState<HTMLElement | null>(null)
  const bar = useMemo(() => ({ trail, title }), [trail, title])
  return (
    <div className="flex min-h-dvh flex-col md:flex-row">
      <aside
        className={`flex shrink-0 flex-col border-line bg-panel max-md:border-b md:sticky md:top-0 md:h-dvh md:w-56 md:border-r ${open ? 'max-md:min-h-dvh' : ''}`}
      >
        <div className="flex h-12 shrink-0 items-center justify-between px-4">
          <Link to="/projects">
            <Logo className="h-6" />
          </Link>
          <button
            type="button"
            aria-expanded={open}
            aria-label="Menu"
            className="-mr-2 cursor-pointer p-2 md:hidden"
            onClick={() => setOpenOn(open ? undefined : path)}
          >
            {open ? <X size={20} /> : <Menu size={20} />}
          </button>
        </div>
        <div
          className={`flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-3 ${open ? '' : 'max-md:hidden'}`}
        >
          {inSettings ? <SettingsMenu /> : <MainMenu />}
          {me.data && <Account name={me.data.name} link={!inSettings} />}
        </div>
      </aside>
      <div className="flex min-w-0 flex-1 flex-col">
        <div className="z-10 flex h-12 shrink-0 items-center border-b border-line bg-page px-6 whitespace-nowrap md:sticky md:top-0">
          <div ref={setTrail} className="contents" />
          <div ref={setTitle} className="truncate" />
        </div>
        <main className="mx-auto w-full max-w-7xl p-6">
          <Bar value={bar}>
            <Load query={me}>{() => children}</Load>
          </Bar>
        </main>
      </div>
      {me.data && <UndoNotice />}
    </div>
  )
}

function MainMenu() {
  return (
    <nav aria-label="Main" className="flex flex-1 flex-col gap-0.5">
      {linked('main').map((area) => (
        <Item key={area.path} to={area.path} icon={area.icon}>
          {area.title}
        </Item>
      ))}
      <div className="mt-4 border-t border-line pt-4">
        <Item to="/settings" icon={Settings}>
          Settings
        </Item>
      </div>
    </nav>
  )
}

/** Stands in the place of the main menu, so that both stay short. */
function SettingsMenu() {
  const groups = [...new Set(settings.map((area) => area.group))]
  return (
    <>
      <Item to="/projects" icon={ArrowLeft}>
        Back to dashboard
      </Item>
      <nav aria-label="Settings" className="flex flex-1 flex-col gap-4">
        {groups.map((group) => (
          <div key={group} className="flex flex-col gap-0.5">
            <p className="px-3 py-1 text-muted">{group}</p>
            {settings
              .filter((area) => area.group === group)
              .map((area) => (
                <Item key={area.path} to={area.path} icon={area.icon}>
                  {area.title}
                </Item>
              ))}
          </div>
        ))}
      </nav>
    </>
  )
}

function Item(props: { to: string; icon?: LucideIcon | undefined; children: string }) {
  const Icon = props.icon
  return (
    <Link
      to={props.to}
      className="flex items-center gap-3 rounded-sm px-3 py-1.5 -outline-offset-2"
      activeProps={{ className: 'bg-selected text-text' }}
      inactiveProps={{ className: 'text-muted hover:text-text' }}
    >
      {Icon && <Icon size={16} className="shrink-0" />}
      {props.children}
    </Link>
  )
}

function Account({ name, link }: { name: string; link: boolean }) {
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
    <div className="flex flex-col gap-2 border-t border-line pt-3">
      <div className="flex items-center justify-between gap-2 px-3">
        <div className="min-w-0">
          <p className="truncate">{name}</p>
          {link && (
            <Link to="/account" className="text-muted hover:text-text">
              Your account
            </Link>
          )}
        </div>
        <button
          type="button"
          className="shrink-0 cursor-pointer text-muted hover:text-text disabled:opacity-50"
          disabled={signOut.isPending}
          onClick={() => signOut.mutate({})}
        >
          Sign out
        </button>
      </div>
      <Problem error={signOut.error} />
    </div>
  )
}
