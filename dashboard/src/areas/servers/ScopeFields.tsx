import { useQuery } from '@tanstack/react-query'
import { Fragment, useState } from 'react'
import { client } from '../../api/client'
import { Problem } from '../../ui'
import { Check } from '../../ui/fields'
import { Tools } from '../../ui/Table'
import { readAll, useProjects, useServices } from '../projects/data'
import { describeScope, type Group, groupsOf, lost, tick } from './scope'

/** The projects and apps of a team that this person may see. Empty until they are read. */
function useGroups(team: string): { groups?: Group[]; error: unknown } {
  const projects = useProjects()
  const services = useServices()
  const environments = useQuery({
    queryKey: ['get', '/environments', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit: 100, after }
        const { data } = await client.GET('/environments', { params: { query } })
        return data!
      }),
  })
  const error = projects.error ?? services.error ?? environments.error
  if (!projects.data || !services.data || !environments.data) return { error }
  return { groups: groupsOf(team, projects.data, environments.data, services.data), error }
}

/** What a place hears about, for people who may not change it. */
export function ScopeText({ team, only }: { team: string; only: string[] }) {
  const { groups } = useGroups(team)
  if (only.length > 0 && !groups) return 'Only some apps or projects'
  return describeScope(only, groups ?? [])
}

/** `undefined` while apps are wanted but none is chosen yet. That is not the whole team. */
export type Only = string[] | undefined

export function Scope(props: { team: string; only: Only; change: (only: Only) => void }) {
  const { team, only, change } = props
  const some = only === undefined || only.length > 0
  // Kept while the other choice is made, so that nothing is lost by looking around.
  const [chosen, setChosen] = useState(only ?? [])
  const choose = (next: string[]) => {
    setChosen(next)
    change(next.length > 0 ? next : undefined)
  }
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="mb-2 font-medium">What it is for</legend>
      <Check
        type="radio"
        name="scope"
        label="The whole team"
        checked={!some}
        onChange={() => change([])}
      />
      <Check
        type="radio"
        name="scope"
        label="Only some apps or projects"
        checked={some}
        onChange={() => choose(chosen)}
      />
      {some && <Pick team={team} only={chosen} change={choose} />}
    </fieldset>
  )
}

function Pick(props: { team: string; only: string[]; change: (only: string[]) => void }) {
  const { team, only, change } = props
  const { groups, error } = useGroups(team)
  const [text, find] = useState('')
  if (error) return <Problem error={error} />
  if (!groups) return <p className="text-muted">Loading…</p>
  const wanted = text.trim().toLowerCase()
  const fits = (name: string) => name.toLowerCase().includes(wanted)
  const found = groups
    .map((group) =>
      fits(group.name) ? group : { ...group, apps: group.apps.filter((app) => fits(app.name)) },
    )
    .filter((group) => fits(group.name) || group.apps.length > 0)
  const hidden = lost(only, groups)
  const size = groups.reduce((sum, { apps }) => sum + 1 + apps.length, 0)
  return (
    <div className="mt-1 flex flex-col gap-3">
      {size > 8 && <Tools label="Find an app or project" text={text} find={find} />}
      <div className="flex max-h-72 flex-col gap-2 overflow-y-auto rounded-md border border-line bg-panel p-3">
        {groups.length === 0 && <p className="text-muted">This team has no projects yet.</p>}
        {groups.length > 0 && found.length === 0 && <p className="text-muted">Nothing found.</p>}
        {found.map(({ id, name, apps }) => (
          <Fragment key={id}>
            <Check
              label={`Everything in ${name}`}
              checked={only.includes(id)}
              onChange={({ target }) => change(tick(only, id, target.checked, groups))}
            />
            {apps.length > 0 && (
              <fieldset className="flex flex-col gap-2 pl-6">
                <legend className="sr-only">{name}</legend>
                {apps.map((app) => (
                  <Check
                    key={app.id}
                    label={app.name}
                    checked={only.includes(app.id) || only.includes(id)}
                    disabled={only.includes(id)}
                    onChange={({ target }) => change(tick(only, app.id, target.checked, groups))}
                  />
                ))}
              </fieldset>
            )}
          </Fragment>
        ))}
        {hidden.length > 0 && (
          <Check
            label={`${hidden.length} more, deleted or hidden from you`}
            checked
            onChange={() => change(only.filter((id) => !hidden.includes(id)))}
          />
        )}
      </div>
      <p className="text-muted">
        {only.length === 0
          ? 'Choose at least one.'
          : 'Previews of an app count too. News about servers, disks and the tunnel goes only to places for the whole team.'}
      </p>
    </div>
  )
}
