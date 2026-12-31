import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router'
import { useMutation } from '@tanstack/react-query'
import { type SubmitEvent, useState } from 'react'
import { useCan } from '../../api/access'
import { ApiError, api, client } from '../../api/client'
import type { Connection, Environment, Project, SourceSpec } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Check, Select, TextArea } from '../../ui/fields'
import { AppFields, GitFields, SETTINGS } from './AppFields'
import { BuildPlace } from './BuildPlace'
import { type Created, createApp, type Plan } from './create'
import { useEnvironments, useRefresh } from './data'
import { readEnvFile } from './env-file'
import { type Form, formOf, settingsOf } from './settings'
import { connectedSource, gitSource } from './source'
import { Trail } from './tabs'

export default function NewApp() {
  const { projectId = '' } = useParams({ strict: false })
  const project = api.useQuery('get', '/projects/{id}', { params: { path: { id: projectId } } })
  const environments = useEnvironments(projectId)
  const can = useCan()
  return (
    <Load query={project}>
      {(inside) => (
        <div>
          <Trail
            steps={[
              { to: '/projects', title: 'Projects' },
              { to: `/projects/${inside.id}`, title: inside.name },
            ]}
          />
          <Screen
            title="New app"
            about={
              <>
                Several services in one file?{' '}
                <Link to={`/compose/new/${inside.id}`} className="underline">
                  Make a Compose project
                </Link>
              </>
            }
          >
            <Load query={environments}>
              {(all) => {
                const place = { team_id: inside.team_id, project_id: inside.id }
                const allowed = all.filter(({ id }) =>
                  can('services.create', { ...place, environment_id: id }),
                )
                return allowed.length === 0 ? (
                  <Empty>Your role does not allow new apps in this project.</Empty>
                ) : (
                  <NewAppForm project={inside} environments={allowed} />
                )
              }}
            </Load>
          </Screen>
        </div>
      )}
    </Load>
  )
}

/** The fields under "More settings". */
const MORE = ['branch', 'root_dir', ...SETTINGS]

const steps = {
  create: async (app: Plan['app']) => {
    const { data } = await client.POST('/services', { body: app })
    return (data as { id: string }).id
  },
  setVar: (id: string, body: Plan['vars'][number]) =>
    client.POST('/services/{id}/env-vars', { params: { path: { id } }, body }),
  deploy: (id: string) =>
    client.POST('/services/{id}/deploys', { params: { path: { id } }, body: {} }),
}

function NewAppForm(props: { project: Project; environments: Environment[] }) {
  const { project, environments } = props
  const [kind, setKind] = useState<'git' | 'image'>('git')
  const [repo, setRepo] = useState('')
  const search: { connection?: string } = useSearch({ strict: false })
  const [connectionId, setConnectionId] = useState(search.connection ?? '')
  const connections = api.useQuery('get', '/connections', { params: { query: { limit: 100 } } })
  const usable = connections.data?.items.filter(
    (one) => one.kind === 'git' && one.team_id === project.team_id,
  )
  const connection = usable?.find((one) => one.id === connectionId)
  const [more, setMore] = useState(false)
  const [envProblem, setEnvProblem] = useState<string>()
  const navigate = useNavigate()
  const refresh = useRefresh()
  const can = useCan()

  const appPage = (id: string) => `/projects/${project.id}/apps/${id}`
  const create = useMutation<Created, Error, Plan>({
    mutationFn: (plan) => createApp(plan, steps),
    onError: (error) => {
      if (error instanceof ApiError && MORE.includes(error.field ?? '')) setMore(true)
    },
    onSuccess: async ({ id, failed }) => {
      if (!failed) await navigate({ to: appPage(id) })
      await refresh()
    },
  })
  const repos = api.useQuery(
    'get',
    '/connections/{id}/repos',
    { params: { path: { id: connection?.id ?? '' } } },
    { enabled: connection !== undefined },
  )

  const known = repos.data?.items.some((one) => one.name === repo) ?? false
  const branches = api.useQuery(
    'get',
    '/connections/{id}/branches',
    { params: { path: { id: connection?.id ?? '' }, query: { repo } } },
    { enabled: known },
  )

  const sourceOf = (form: Form): SourceSpec => {
    const written = form.repo ?? ''
    if (kind === 'image') return { kind, repo: written }
    const found = connection ? connectedSource(written, connection) : gitSource(written)
    return {
      ...found,
      branch: form.branch || found.branch || null,
      root_dir: form.root_dir || found.root_dir || '',
    }
  }

  const send = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault()
    const form = formOf(event.currentTarget)
    const { vars, problem } = readEnvFile(form.env ?? '')
    setEnvProblem(problem)
    if (problem) return
    const deploy = (event.nativeEvent as unknown as { submitter?: HTMLElement }).submitter
    const environment_id = form.environment_id ?? environments[0]!.id
    const settings = Object.fromEntries(
      Object.entries(settingsOf(form)).filter(([, value]) => value !== null),
    ) as Plan['app']['settings']
    create.mutate({
      app: { environment_id, kind: 'app', name: form.name ?? '', source: sourceOf(form), settings },
      vars,
      deploy: deploy?.dataset.deploy !== 'no',
    })
  }

  const made = create.data
  if (made?.failed) {
    return (
      <Panel>
        <div className="flex flex-col items-start gap-3">
          <p>The app was created, but {made.failed} did not work.</p>
          <Problem error={made.problem} />
          <Link to={appPage(made.id)} className="underline">
            Open the app
          </Link>
        </div>
      </Panel>
    )
  }

  const place = { team_id: project.team_id, project_id: project.id }
  const mayDeploy = environments.some(({ id }) =>
    can('deploys.create', { ...place, environment_id: id }),
  )
  const mayAddVars = environments.some(({ id }) =>
    can('env_vars.create', { ...place, environment_id: id }),
  )
  const fields = ['name', 'repo', ...MORE]
  return (
    <form className="flex max-w-lg flex-col gap-4" onSubmit={send}>
      <Field label="Name" name="name" required error={create.error} />
      {environments.length > 1 && (
        <Select label="Environment" name="environment_id">
          {environments.map((environment) => (
            <option key={environment.id} value={environment.id}>
              {environment.name}
            </option>
          ))}
        </Select>
      )}

      <fieldset className="flex flex-col gap-2">
        <legend className="mb-1">Where it comes from</legend>
        <Check
          type="radio"
          name="kind"
          label="Git repository"
          checked={kind === 'git'}
          onChange={() => setKind('git')}
        />
        <Check
          type="radio"
          name="kind"
          label="Docker image"
          checked={kind === 'image'}
          onChange={() => setKind('image')}
        />
      </fieldset>

      {kind === 'image' ? (
        <Field
          key="image"
          label="Image"
          name="repo"
          required
          autoCapitalize="none"
          placeholder="nginx:1.29"
          error={create.error}
        />
      ) : (
        <>
          <Account
            project={project}
            here={`/projects/${project.id}/new-app`}
            connections={usable ?? []}
            chosen={connection?.id ?? ''}
            choose={setConnectionId}
          />
          <Field
            key="repo"
            label="Repository"
            name="repo"
            required
            value={repo}
            onChange={(event) => setRepo(event.target.value)}
            autoCapitalize="none"
            list="repos"
            placeholder="https://github.com/owner/name"
            hint={
              connection
                ? 'Git submodules must be public.'
                : 'An address, or owner/name for GitHub.'
            }
            error={create.error}
          />
          <datalist id="repos">
            {repos.data?.items.map((one) => (
              <option key={one.name} value={one.name}>
                {one.name}
              </option>
            ))}
          </datalist>
          {connection?.provider === 'github' && <BuildPlace error={create.error} />}
        </>
      )}

      <details
        open={more}
        onToggle={(event) => setMore(event.currentTarget.open)}
        // A field that is wrong must not stay hidden.
        onInvalidCapture={() => setMore(true)}
      >
        <summary className="cursor-pointer">More settings</summary>
        <div className="mt-4 flex flex-col gap-4">
          {kind === 'git' && (
            <GitFields
              error={create.error}
              branches={(known && branches.data?.items.map((one) => one.name)) || []}
            />
          )}
          <AppFields error={create.error} builds={kind === 'git'} />
        </div>
      </details>

      {mayAddVars && (
        <TextArea
          label="Env vars"
          name="env"
          placeholder="NAME=value"
          hint="One on each line, or the text of a .env file. They are saved as secrets."
        />
      )}
      {envProblem && <Problem error={new Error(envProblem)} />}
      <p className="text-muted">
        Files that the app writes to its own disk are lost with the next deploy.
      </p>
      <Problem error={create.error} fields={fields} />
      <div className="flex flex-wrap gap-2">
        {mayDeploy && (
          <Button type="submit" disabled={create.isPending}>
            Create and deploy
          </Button>
        )}
        <Button type="submit" look="plain" data-deploy="no" disabled={create.isPending}>
          Create without deploying
        </Button>
      </div>
    </form>
  )
}

type AccountProps = {
  project: Project
  /** The page to come back to after connecting. */
  here: string
  connections: Connection[]
  chosen: string
  choose: (id: string) => void
}

/** Chooses the connection that may read a private repository. */
export function Account({ project, here, connections, chosen, choose }: AccountProps) {
  const can = useCan()
  const github = connections.some((one) => one.provider === 'github')
  return (
    <>
      {connections.length > 0 ? (
        <Select
          label="Read it with"
          value={chosen}
          onChange={(event) => choose(event.target.value)}
        >
          <option value="">Nothing, it is public</option>
          {connections.map((one) => (
            <option key={one.id} value={one.id}>
              {one.name}
            </option>
          ))}
        </Select>
      ) : (
        <p className="text-muted">
          A public repository works right away. A private one needs a connection to its Git host.
        </p>
      )}
      {!github && can('connections.create', { team_id: project.team_id }) && (
        <Link
          to="/connect"
          search={{ team: project.team_id, next: here }}
          className="self-start underline"
        >
          Connect GitHub
        </Link>
      )}
    </>
  )
}
