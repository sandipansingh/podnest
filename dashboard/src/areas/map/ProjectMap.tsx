import { type ReactNode, useMemo, useState } from 'react'
import { api } from '../../api/client'
import type { Project, ProjectMap as Data } from '../../api/schema'
import { Button, Empty, Field, Load } from '../../ui'
import { Drawing } from './Drawing'
import { filter, type Place, places } from './facts'
import { List } from './List'

export default function ProjectMap({ project }: { project: Project }) {
  const map = api.useQuery(
    'get',
    '/projects/{id}/map',
    { params: { path: { id: project.id } } },
    // Deploys also start by themselves, for example after a push.
    { refetchInterval: 10_000 },
  )
  return <Load query={map}>{(data) => <Found projectId={project.id} data={data} />}</Load>
}

function Found({ projectId, data }: { projectId: string; data: Data }) {
  // A drawing is hard to use on a phone, so that starts with the list.
  const [drawn, setDrawn] = useState(() => matchMedia('(min-width: 768px)').matches)
  const [text, setText] = useState('')
  const all = useMemo(() => places(projectId, data), [projectId, data])
  const shown = useMemo(() => filter(all, text), [all, text])
  if (all.length === 0) return <Empty>Nothing runs in this project yet.</Empty>
  return (
    <>
      <div className="flex flex-wrap items-end justify-between gap-4">
        <Field
          label="Find"
          type="search"
          value={text}
          onChange={(event) => setText(event.target.value)}
        />
        <fieldset className="flex gap-1">
          <legend className="sr-only">Show as</legend>
          <Choice chosen={drawn} choose={() => setDrawn(true)}>
            Map
          </Choice>
          <Choice chosen={!drawn} choose={() => setDrawn(false)}>
            List
          </Choice>
        </fieldset>
      </div>
      <output className="sr-only">{text.trim() && `${count(shown)} found`}</output>
      {shown.length === 0 && <Empty>Nothing matches “{text.trim()}”.</Empty>}
      {shown.map((place) => (
        <section key={place.id} aria-labelledby={place.id} className="flex flex-col gap-3">
          <h2 id={place.id} className="font-medium">
            {place.name}
          </h2>
          {drawn ? <Drawing place={place} /> : <List items={place.items} />}
        </section>
      ))}
    </>
  )
}

const count = (shown: Place[]) => shown.reduce((sum, place) => sum + place.items.length, 0)

function Choice(props: { chosen: boolean; choose: () => void; children: ReactNode }) {
  return (
    <Button
      look="plain"
      aria-pressed={props.chosen}
      className={props.chosen ? 'bg-selected' : 'text-muted'}
      onClick={props.choose}
    >
      {props.children}
    </Button>
  )
}
