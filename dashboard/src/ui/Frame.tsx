import { useQueryClient } from '@tanstack/react-query'
import { Link, useLocation, useNavigate } from '@tanstack/react-router'
import { ArrowLeft, LogOut, type LucideIcon, Menu, Search, Settings, X } from 'lucide-react'
import { lazy, type ReactNode, Suspense, useEffect, useMemo, useRef, useState } from 'react'
import { api } from '../api/client'
import { type Area, areas, isUseful } from '../areas'
import { CodesNeeded } from '../areas/account/CodesNeeded'
import { Load, Problem } from '.'
import { Logo } from './branding'
import { UndoNotice } from './changes'
import { useSlide } from './slide'
import { opensSearch } from './find'
import { Bar } from './Trail'
import { closeUndo } from './undo'

const Jump = lazy(() => import('./Jump').then((all) => ({ default: all.Jump })))

const linked = (nav: Area['nav']) => areas.filter((area) => area.nav === nav)
const main = linked('main')
const settings = linked('settings')
/** Without the pages that would be empty for this person. */
function useUseful(all: Area[]) {
  const me = api.useQuery('get', '/me').data
  return me ? all.filter((area) => isUseful(area, me.teams)) : all
}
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
  const [actions, setActions] = useState<HTMLElement | null>(null)
  const bar = useMemo(() => ({ trail, title, actions }), [trail, title, actions])
  const [searching, setSearching] = useState(false)
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!opensSearch(event)) return
      if (document.querySelector('dialog[open]')) return
      event.preventDefault()
      setSearching(true)
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [])
  return (
    <div className="flex min-h-dvh flex-col md:flex-row">
      <aside
        className={`flex shrink-0 flex-col border-line bg-panel max-md:border-b md:sticky md:top-0 md:h-dvh md:w-60 md:border-r ${open ? 'max-md:min-h-dvh' : ''}`}
      >
        <div className="flex h-14 shrink-0 items-center justify-between px-5">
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
          className={`flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-3 max-md:motion-safe:animate-rise ${open ? '' : 'max-md:hidden'}`}
        >
          <button
            type="button"
            className="flex h-9 shrink-0 cursor-pointer items-center gap-2.5 rounded-md border border-line-strong/60 bg-page px-3 text-muted transition-colors hover:border-line-strong hover:text-text"
            onClick={() => setSearching(true)}
          >
            <Search size={16} />
            Search
            <kbd
              aria-hidden="true"
              className="ml-auto rounded-sm border border-line-strong/60 bg-raised px-1.5 font-sans text-[11px]"
            >
              {/Mac|iPhone|iPad/.test(navigator.userAgent) ? '⌘ K' : 'Ctrl K'}
            </kbd>
          </button>
          {inSettings ? <SettingsMenu /> : <MainMenu />}
          {me.data && <Account name={me.data.name} link={!inSettings} />}
        </div>
      </aside>
      <div className="flex min-w-0 flex-1 flex-col">
        <div className="z-10 flex h-14 shrink-0 items-center border-b border-line bg-page/85 px-6 whitespace-nowrap backdrop-blur-md max-md:px-4 md:sticky md:top-0">
          <div ref={setTrail} className="contents" />
          <div ref={setTitle} className="truncate font-medium" />
          <div ref={setActions} className="ml-auto flex shrink-0 items-center gap-2 pl-4" />
        </div>
        <main className="mx-auto w-full max-w-[100rem] p-6 max-md:p-4">
          <Bar value={bar}>
            <Load query={me}>
              {(person) => (
                <>
                  <CodesNeeded me={person} />
                  {children}
                </>
              )}
            </Load>
          </Bar>
        </main>
      </div>
      {me.data && <UndoNotice />}
      {searching && me.data && (
        <Suspense>
          <Jump close={() => setSearching(false)} />
        </Suspense>
      )}
    </div>
  )
}

function MainMenu() {
  const useful = useUseful(main)
  // “General” comes first, if the person may see it.
  const first = useUseful(settings).find((area) => area.path === '/settings') ?? settings[0]
  const menu = useRef<HTMLElement>(null)
  useSlide(menu, 'Main', '::before')
  return (
    <nav ref={menu} aria-label="Main" className="isolate flex flex-1 flex-col gap-0.5">
      {useful.map((area) => (
        <Item key={area.path} to={area.path} icon={area.icon}>
          {area.title}
        </Item>
      ))}
      <div className="mt-4 border-t border-line pt-4">
        <Item to={first?.path ?? '/settings'} icon={Settings}>
          Settings
        </Item>
      </div>
    </nav>
  )
}

/** Stands in the place of the main menu, so that both stay short. */
function SettingsMenu() {
  const useful = useUseful(settings)
  const groups = [...new Set(useful.map((area) => area.group))]
  const menu = useRef<HTMLElement>(null)
  useSlide(menu, 'Settings', '::before')
  return (
    <>
      <Item to="/projects" icon={ArrowLeft}>
        Back to dashboard
      </Item>
      <nav ref={menu} aria-label="Settings" className="isolate flex flex-1 flex-col gap-4">
        {groups.map((group) => (
          <div key={group} className="flex flex-col gap-0.5">
            <p className="px-3 py-1.5 text-[13px] text-asleep/70">{group}</p>
            {useful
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

// The ground of the chosen one is a part of its own, so that it can slide to the next. See `useSlide`.
const mark =
  'before:absolute before:inset-0 before:-z-10 before:origin-top-left before:rounded-md before:bg-selected'

function Item(props: { to: string; icon?: LucideIcon | undefined; children: string }) {
  const Icon = props.icon
  return (
    <Link
      to={props.to}
      className="relative flex h-9 items-center gap-3 rounded-md px-3 font-medium -outline-offset-2 transition-colors"
      activeProps={{ className: `text-text ${mark}` }}
      inactiveProps={{ className: 'text-muted hover:bg-raised hover:text-text' }}
    >
      {Icon && <Icon size={17} className="shrink-0" />}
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
      <div className="flex items-center gap-3 px-1">
        <span
          aria-hidden="true"
          className="grid size-8 shrink-0 place-items-center rounded-full border border-line-strong bg-selected font-semibold"
        >
          {name.slice(0, 1).toUpperCase()}
        </span>
        <div className="min-w-0 flex-1 leading-tight">
          <p className="truncate font-medium">{name}</p>
          {link && (
            <Link to="/account" className="text-[13px] text-muted hover:text-text">
              Your account
            </Link>
          )}
        </div>
        <button
          type="button"
          aria-label="Sign out"
          title="Sign out"
          className="shrink-0 cursor-pointer rounded-md p-2 text-muted transition-colors hover:bg-raised hover:text-text disabled:opacity-50"
          disabled={signOut.isPending}
          onClick={() => signOut.mutate({})}
        >
          <LogOut size={16} />
        </button>
      </div>
      <Problem error={signOut.error} />
    </div>
  )
}
