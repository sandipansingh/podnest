import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Environment, Project } from '../../api/schema'
import { Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Dropdown } from '../../ui/Dropdown'
import { box } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { useEnvironments, useRefresh } from '../projects/data'

type Chosen = { domain_id: string; host?: string | null } | null | undefined
type Choice = { domain_id: string; host: string }

/** Names below a domain of one's own for all apps of a project, on its settings. */
export function BaseDomains({ project }: { project: Project }) {
  const can = useCan()
  const params = { path: { id: project.id } }
  const bases = api.useQuery('get', '/projects/{id}/base-domain', { params })
  const environments = useEnvironments(project.id)
  const place = { team_id: project.team_id, project_id: project.id }
  const may = (environment?: Environment) =>
    can('domains.create', { ...place, environment_id: environment?.id })
  const own = (environments.data ?? []).filter(({ kind }) => kind !== 'preview')
  return (
    <Section
      title="Base domain"
      about="Each app gets its short name below it, next to its address from Podnest."
    >
      <Load query={bases}>
        {({ project: whole, environments: chosen, choices }) => {
          const ofEnvironment = (id: string) =>
            chosen.find(({ environment_id }) => environment_id === id)?.base
          if (!choices.length && !whole && !chosen.some(({ base }) => base)) {
            return (
              <List>
                <Row
                  title="No domain can be used yet"
                  about="First add a domain with a star, such as *.dev.example.com, to an app of this team. Once it is active, choose it here."
                />
              </List>
            )
          }
          return (
            <List label="Base domains">
              <Base
                name="The whole project"
                none="None"
                chosen={whole}
                choices={choices}
                may={may()}
                project={project.id}
              />
              {own.map((environment) => (
                <Base
                  key={environment.id}
                  name={environment.name}
                  none={whole ? 'As the project' : 'None'}
                  chosen={ofEnvironment(environment.id)}
                  choices={choices}
                  may={may(environment)}
                  environment={environment.id}
                />
              ))}
            </List>
          )
        }}
      </Load>
    </Section>
  )
}

type BaseProps = {
  name: string
  none: string
  chosen: Chosen
  choices: Choice[]
  may: boolean
} & ({ project: string; environment?: never } | { environment: string; project?: never })

function Base({ name, none, chosen, choices, may, project, environment }: BaseProps) {
  const refresh = useRefresh()
  const done = {
    onSuccess: async (answer: unknown) => {
      offerUndo('The base domain was changed.', answer)
      await refresh()
    },
  }
  const ofProject = api.useMutation('put', '/projects/{id}/base-domain', done)
  const ofEnvironment = api.useMutation('put', '/environments/{id}/base-domain', done)
  const { error, isPending } = project ? ofProject : ofEnvironment
  const save = (domain_id: string | null) => {
    const body = { domain_id }
    if (project) ofProject.mutate({ params: { path: { id: project } }, body })
    if (environment) ofEnvironment.mutate({ params: { path: { id: environment } }, body })
  }
  const isListed = choices.some(({ domain_id }) => domain_id === chosen?.domain_id)
  const about = !chosen
    ? undefined
    : chosen.host
      ? `For example https://my-app.${chosen.host}`
      : 'This domain does not lead here any more, so the apps have no address below it.'
  return (
    <Row
      title={name}
      about={
        <>
          {about}
          <Problem error={error} />
        </>
      }
    >
      <Dropdown
        aria-label={`Base domain of ${name}`}
        className={`h-10 ${box}`}
        place="w-64 max-w-full"
        value={chosen?.domain_id ?? ''}
        disabled={!may || isPending}
        onChange={(event) => save(event.target.value || null)}
      >
        <option value="">{none}</option>
        {chosen && !isListed && (
          <option value={chosen.domain_id}>{chosen.host ?? 'A domain that is gone'}</option>
        )}
        {choices.map(({ domain_id, host }) => (
          <option key={domain_id} value={domain_id}>
            {host}
          </option>
        ))}
      </Dropdown>
    </Row>
  )
}
