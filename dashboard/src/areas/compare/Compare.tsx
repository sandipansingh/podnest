import { Link } from '@tanstack/react-router'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Compared, Comparison, Difference, Project } from '../../api/schema'
import { Empty, Load } from '../../ui'
import { Section } from '../../ui/Card'
import { Select } from '../../ui/fields'
import { List } from '../../ui/Table'
import { useEnvironments } from '../projects/data'
import { type Names, nameOf, notCompared, noteOf, pairOf, sorted, valueOf } from './words'

/** Two environments of a project side by side. It changes nothing. */
export default function Compare({ project }: { project: Project }) {
  const can = useCan()
  const environments = useEnvironments(project.id)
  const [chosen, choose] = useState<{ here?: string; there?: string }>({})
  return (
    <Load query={environments}>
      {(items) => {
        const place = { team_id: project.team_id, project_id: project.id }
        const all = items.filter(
          ({ id, kind }) =>
            kind !== 'preview' && can('services.read', { ...place, environment_id: id }),
        )
        const pair = pairOf(all, chosen.here, chosen.there)
        if (!pair) {
          return <Empty>With a second environment, you can compare the two here.</Empty>
        }
        const { here, there } = pair
        const options = (without?: string) =>
          all
            .filter(({ id }) => id !== without)
            .map(({ id, name }) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))
        return (
          <div className="flex flex-col gap-8">
            <div className="flex flex-col gap-3">
              <div className="grid max-w-2xl grid-cols-1 gap-4 sm:grid-cols-2">
                <Select
                  label="Compare"
                  value={here.id}
                  onChange={({ target }) => choose({ here: target.value, there: there.id })}
                >
                  {options()}
                </Select>
                <Select
                  label="With"
                  value={there.id}
                  onChange={({ target }) => choose({ here: here.id, there: target.value })}
                >
                  {options(here.id)}
                </Select>
              </div>
              <p className="text-muted">
                Apps and databases belong together if they have the same name. Domains, servers,
                volumes and scheduled jobs are not compared.
              </p>
            </div>
            <Result
              key={`${here.id} ${there.id}`}
              project={project}
              ids={{ here: here.id, there: there.id }}
              names={{ here: here.name, there: there.name }}
            />
          </div>
        )
      }}
    </Load>
  )
}

type ResultProps = { project: Project; ids: Names; names: Names }
type Service = Comparison['services'][number]

function Result({ project, ids, names }: ResultProps) {
  const query = api.useQuery('get', '/environments/{id}/compare/{other}', {
    params: { path: { id: ids.here, other: ids.there } },
  })
  return (
    <Load query={query}>
      {(all) => {
        const { onlyHere, onlyThere, different, same } = sorted(all.services)
        const differs =
          onlyHere.length + onlyThere.length + different.length + all.shared.differences.length > 0
        return (
          <>
            {!differs && (
              <Empty>
                {`Nothing that Podnest compares is different in ${names.here} and ${names.there}.`}
              </Empty>
            )}
            <Only project={project} place={names.here} services={onlyHere} />
            <Only project={project} place={names.there} services={onlyThere} />
            {different.map((service) => (
              <Section
                key={`${service.here_id}`}
                title={service.name}
                actions={
                  <span className="flex flex-wrap gap-x-4">
                    <Open project={project} service={service} id={service.here_id}>
                      {names.here}
                    </Open>
                    <Open project={project} service={service} id={service.there_id}>
                      {names.there}
                    </Open>
                  </span>
                }
              >
                <Differences label={service.name} compared={service} names={names} />
              </Section>
            ))}
            {(all.shared.differences.length > 0 || all.shared.not_compared.length > 0) && (
              <Section
                title="Env vars of the whole environment"
                about="Every app in the environment gets them."
              >
                <Differences
                  label="Env vars of the whole environment"
                  compared={all.shared}
                  names={names}
                />
              </Section>
            )}
            {same.length > 0 && (
              <Section title="No difference found">
                <List label="No difference found">
                  {same.map((service) => (
                    <li key={service.here_id} className="flex flex-col gap-1 px-4 py-3">
                      <p className="font-medium wrap-anywhere">{service.name}</p>
                      <Gap compared={service} />
                    </li>
                  ))}
                </List>
              </Section>
            )}
            {!all.env_vars && (
              <p className="text-muted">
                Env vars are not compared, because you may not read those of both environments.
              </p>
            )}
          </>
        )
      }}
    </Load>
  )
}

type OnlyProps = { project: Project; place: string; services: Service[] }

function Only({ project, place, services }: OnlyProps) {
  if (services.length === 0) return null
  return (
    <Section title={`Only in ${place}`}>
      <List label={`Only in ${place}`}>
        {services.map((service) => (
          <li key={service.here_id ?? service.there_id} className="px-4 py-3">
            <Open project={project} service={service} id={service.here_id ?? service.there_id}>
              {service.name}
            </Open>
          </li>
        ))}
      </List>
    </Section>
  )
}

type OpenProps = {
  project: Project
  service: Service
  id?: string | null
  children: ReactNode
}

function Open({ project, service, id, children }: OpenProps) {
  const to = service.kind === 'database' ? `/databases/${id}` : `/projects/${project.id}/apps/${id}`
  return (
    <Link to={to} className="font-medium wrap-anywhere underline-offset-4 hover:underline">
      {children}
    </Link>
  )
}

function Differences(props: { label: string; compared: Compared; names: Names }) {
  const { differences } = props.compared
  return (
    <>
      {differences.length > 0 && (
        <List label={props.label}>
          {differences.map((one) => (
            <One key={`${one.kind} ${one.name}`} one={one} names={props.names} />
          ))}
        </List>
      )}
      <Gap compared={props.compared} />
    </>
  )
}

function Gap({ compared }: { compared: Compared }) {
  const text = notCompared(compared.not_compared)
  return text && <p className="text-muted wrap-anywhere">{text}</p>
}

function One({ one, names }: { one: Difference; names: Names }) {
  const note = noteOf(one, names)
  return (
    <li className="flex flex-col gap-2 px-4 py-3">
      <p className="font-medium wrap-anywhere">
        <span className={one.kind === 'env_var' ? 'font-mono' : ''}>{nameOf(one)}</span>
        {one.kind === 'env_var' && <span className="font-normal text-muted"> · Env var</span>}
      </p>
      {note ? (
        <p className="text-muted">{note}</p>
      ) : (
        <dl className="grid grid-cols-1 gap-x-6 gap-y-2 md:grid-cols-2">
          <Value title={names.here} text={valueOf(one, one.here)} />
          <Value title={names.there} text={valueOf(one, one.there)} />
        </dl>
      )}
    </li>
  )
}

const Value = ({ title, text }: { title: string; text: string }) => (
  <div className="min-w-0">
    <dt className="text-[13px] text-muted">{title}</dt>
    <dd className="max-h-40 overflow-y-auto whitespace-pre-wrap wrap-anywhere">{text}</dd>
  </div>
)
