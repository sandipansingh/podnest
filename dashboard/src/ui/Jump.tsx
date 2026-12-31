// The focus stays in the field while the arrows move, so the found places are no real options.
/* oxlint-disable jsx-a11y/prefer-tag-over-role */
import { useNavigate } from '@tanstack/react-router'
import { CornerDownLeft, Search } from 'lucide-react'
import { type KeyboardEvent, useEffect, useId, useRef, useState } from 'react'
import { areas } from '../areas'
import { useProjects, useServices } from '../areas/projects/data'
import { Tile } from './Tile'

type Place = { key: string; title: string; about: string; to: string; of?: string[] }
const MOST = 8

/** Finds a project, an app, a database or a page by its name, and goes there. */
export function Jump({ close }: { close: () => void }) {
  const navigate = useNavigate()
  const dialog = useRef<HTMLDialogElement>(null)
  const list = useId()
  const [text, setText] = useState('')
  const [at, setAt] = useState(0)
  const projects = useProjects().data ?? []
  const services = useServices().data ?? []
  useEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])

  const names = new Map(projects.map(({ id, name }) => [id, name]))
  const places: Place[] = [
    ...projects.map(({ id, name }) => ({
      key: id,
      title: name,
      about: 'Project',
      to: `/projects/${id}`,
    })),
    ...services.flatMap(({ id, name, kind, project_id, source, database }) => {
      if (kind !== 'app' && kind !== 'database') return []
      const to = kind === 'app' ? `/projects/${project_id}/apps/${id}` : `/databases/${id}`
      const of = [database?.engine ?? source?.kind ?? kind]
      return [{ key: id, title: name, about: names.get(project_id) ?? '', to, of }]
    }),
    ...areas
      .filter(({ nav }) => nav !== 'none')
      .map(({ path, title }) => ({ key: path, title, about: 'Page', to: path })),
  ]
  const wanted = text.trim().toLowerCase()
  const found = places
    .filter(({ title }) => title.toLowerCase().includes(wanted))
    .toSorted((a, b) => Number(starts(b, wanted)) - Number(starts(a, wanted)))
    .slice(0, MOST)
  const chosen = found[Math.min(at, found.length - 1)]

  const go = (place: Place | undefined) => {
    if (!place) return
    close()
    void navigate({ to: place.to })
  }
  const onKey = (event: KeyboardEvent) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key]
    if (step) {
      event.preventDefault()
      setAt((Math.min(at, found.length - 1) + step + found.length) % Math.max(1, found.length))
    } else if (event.key === 'Enter') {
      event.preventDefault()
      go(chosen)
    }
  }
  return (
    <dialog
      ref={dialog}
      aria-label="Search"
      onCancel={(event) => {
        event.preventDefault()
        close()
      }}
      className="mx-auto mt-[14vh] w-[min(36rem,calc(100%-2rem))] overflow-hidden rounded-lg border border-line-strong bg-panel text-text shadow-over backdrop:bg-page/70 backdrop:backdrop-blur-[2px]"
    >
      <div className="flex items-center gap-3 border-b border-line px-4">
        <Search size={18} className="text-muted" />
        <input
          type="text"
          role="combobox"
          aria-label="Search projects, apps and pages"
          aria-expanded="true"
          aria-controls={list}
          aria-activedescendant={chosen && `${list} ${chosen.key}`}
          placeholder="Search projects, apps and pages"
          autoComplete="off"
          value={text}
          onChange={(event) => {
            setText(event.target.value)
            setAt(0)
          }}
          onKeyDown={onKey}
          className="h-14 flex-1 bg-transparent text-base outline-none placeholder:text-muted"
        />
      </div>
      {found.length === 0 && <p className="p-6 text-muted">Nothing has this name.</p>}
      <div id={list} role="listbox" aria-label="Found" className="p-2">
        {found.map((place) => (
          <div
            key={place.key}
            id={`${list} ${place.key}`}
            role="option"
            tabIndex={-1}
            aria-selected={place === chosen}
            className={`flex cursor-pointer items-center gap-3 rounded-md px-3 py-2 ${place === chosen ? 'bg-selected' : 'hover:bg-raised'}`}
            onClick={() => go(place)}
            onKeyDown={onKey}
          >
            <Tile size="small" name={place.title} {...(place.of && { of: place.of })} />
            <span className="min-w-0 truncate font-medium">{place.title}</span>
            <span className="truncate text-muted">{place.about}</span>
            {place === chosen && <CornerDownLeft size={14} className="ml-auto text-muted" />}
          </div>
        ))}
      </div>
    </dialog>
  )
}

const starts = ({ title }: Place, text: string) => title.toLowerCase().startsWith(text)
