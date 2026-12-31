import { useMutation } from '@tanstack/react-query'
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router'
import { type SubmitEvent, useState } from 'react'
import { useCan } from '../../api/access'
import { ApiError, api, client } from '../../api/client'
import type { Environment, NewCompose as New, Project } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Check, Select, TextArea } from '../../ui/fields'
import { GitFields } from '../projects/AppFields'
import { useEnvironments, useRefresh } from '../projects/data'
import { readEnvFile } from '../projects/env-file'
import { Account } from '../projects/NewApp'
import { formOf } from '../projects/settings'
import { connectedSource, gitSource } from '../projects/source'
import { Trail } from '../projects/tabs'
import { choicesOf, type FileRow, filesOf, type PageRow, textOf } from './form'
import {
  Card,
  Files,
  Pages,
  PathField,
  Registries,
  SETTINGS,
  StackFields,
  useShownSettings,
} from './StackFields'

export default function NewCompose() {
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
          <Screen title="New Compose project">
            <Load query={environments}>
              {(all) => {
                const place = { team_id: inside.team_id, project_id: inside.id }
                const allowed = all.filter(({ id }) =>
                  can('services.create', { ...place, environment_id: id }),
                )
                return allowed.length === 0 ? (
                  <Empty>Your role does not allow new Compose projects here.</Empty>
                ) : (
                  <NewForm project={inside} environments={allowed} />
                )
              }}
            </Load>
          </Screen>
        </div>
      )}
    </Load>
  )
}

/** The fields under "More settings". `web` has no field of its own to show an error at. */
const MORE = ['branch', 'root_dir', 'path', 'web', 'registries', ...SETTINGS]

/** The project is there, but its deploy did not start because of `failed`. */
type Made = { id: string; failed?: unknown }

function NewForm({ project, environments }: { project: Project; environments: Environment[] }) {
  // Set when somebody comes back from connecting their GitHub.
  const search: { connection?: string } = useSearch({ strict: false })
  const [kind, setKind] = useState<'paste' | 'git'>(search.connection ? 'git' : 'paste')
  const [connectionId, setConnectionId] = useState(search.connection ?? '')
  const connections = api.useQuery('get', '/connections', { params: { query: { limit: 100 } } })
  const usable = connections.data?.items.filter(
    (one) => one.kind === 'git' && one.team_id === project.team_id,
  )
  const connection = usable?.find((one) => one.id === connectionId)
  const [pages, setPages] = useState<PageRow[]>([])
  const [files, setFiles] = useState<FileRow[]>([])
  const [registries, setRegistries] = useState<string[]>([])
  const [more, setMore] = useState(false)
  const [problem, setProblem] = useState<string>()
  const navigate = useNavigate()
  const refresh = useRefresh()
  const can = useCan()
  const settings = useShownSettings()

  const create = useMutation<Made, Error, { body: New; deploy: boolean }>({
    // Fails only if there is no project, so trying again never makes a second one.
    mutationFn: async ({ body, deploy }) => {
      const { data } = await client.POST('/compose', { body })
      const { id } = data as { id: string }
      try {
        if (deploy) {
          await client.POST('/services/{id}/deploys', { params: { path: { id } }, body: {} })
        }
        return { id }
      } catch (failed) {
        return { id, failed }
      }
    },
    // It holds passwords.
    gcTime: 0,
    onError: (error) => {
      if (error instanceof ApiError && MORE.includes(error.field ?? '')) setMore(true)
    },
    onSuccess: async ({ id, failed }) => {
      if (!failed) await navigate({ to: `/compose/${id}` })
      await refresh()
    },
  })
  const repos = api.useQuery(
    'get',
    '/connections/{id}/repos',
    { params: { path: { id: connection?.id ?? '' } } },
    { enabled: connection !== undefined },
  )

  const send = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault()
    const form = formOf(event.currentTarget)
    const env = readEnvFile(form.env ?? '')
    const next = filesOf(files)
    const wrong = env.problem ? `Values: ${env.problem}` : kind === 'paste' && next.problem
    setProblem(wrong || undefined)
    if (wrong) return
    const submitter = (event.nativeEvent as unknown as { submitter?: HTMLElement }).submitter
    const body: New = {
      environment_id: form.environment_id ?? environments[0]!.id,
      name: form.name ?? '',
      env: Object.fromEntries(env.vars.map(({ name, value }) => [name, value])),
      ...choicesOf(form, pages, registries),
    }
    if (kind === 'paste') {
      Object.assign(body, { compose: textOf(event.currentTarget, 'compose'), files: next.files })
    } else {
      const repo = form.repo ?? ''
      const found = connection ? connectedSource(repo, connection) : gitSource(repo)
      body.path = form.path || null
      body.source = {
        ...found,
        branch: form.branch || found.branch || null,
        root_dir: form.root_dir || found.root_dir || '',
      }
    }
    create.mutate({ body, deploy: submitter?.dataset.deploy !== 'no' })
  }

  const made = create.data
  if (made?.failed) {
    return (
      <Panel>
        <div className="flex flex-col items-start gap-3">
          <p>The project was created, but the deploy did not start.</p>
          <Problem error={made.failed} />
          <Link to={`/compose/${made.id}`} className="underline">
            Open the project
          </Link>
        </div>
      </Panel>
    )
  }

  const { error } = create
  const place = { team_id: project.team_id, project_id: project.id }
  const mayDeploy = environments.some(({ id }) =>
    can('deploys.create', { ...place, environment_id: id }),
  )
  const shown = ['name', kind === 'git' ? 'repo' : 'compose', 'branch', 'root_dir', 'path']
  return (
    <form className="grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_26rem]" onSubmit={send}>
      <Card>
        <Field label="Name" name="name" required error={error} />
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
          <legend className="mb-1">Where the Compose file comes from</legend>
          <Check
            type="radio"
            name="kind"
            label="I paste it in"
            checked={kind === 'paste'}
            onChange={() => setKind('paste')}
          />
          <Check
            type="radio"
            name="kind"
            label="Git repository"
            checked={kind === 'git'}
            onChange={() => setKind('git')}
          />
        </fieldset>

        {kind === 'paste' ? (
          <>
            <TextArea
              label="Compose file"
              name="compose"
              required
              rows={16}
              placeholder={'services:\n  web:\n    image: nginx:1.29\n    ports: ["80"]'}
              error={error}
            />
            <Files rows={files} change={setFiles} />
          </>
        ) : (
          <>
            <Account
              project={project}
              here={`/compose/new/${project.id}`}
              connections={usable ?? []}
              chosen={connection?.id ?? ''}
              choose={setConnectionId}
            />
            <Field
              label="Repository"
              name="repo"
              required
              autoCapitalize="none"
              list="repos"
              placeholder="https://github.com/owner/name"
              hint="An address, or owner/name for GitHub."
              error={error}
            />
            <datalist id="repos">
              {repos.data?.items.map((repo) => (
                <option key={repo.name} value={repo.name}>
                  {repo.name}
                </option>
              ))}
            </datalist>
          </>
        )}
      </Card>
      <Card>
        <TextArea
          label="Values"
          name="env"
          placeholder="DB_PASSWORD=value"
          hint={
            'For each ${NAME} in the file, one on each line. They are saved as secret env vars.'
          }
        />

        <details
          open={more}
          onToggle={(event) => setMore(event.currentTarget.open)}
          // A field that is wrong must not stay hidden.
          onInvalidCapture={() => setMore(true)}
        >
          <summary className="cursor-pointer">More settings</summary>
          <div className="mt-4 flex flex-col gap-4">
            {kind === 'git' && (
              <>
                <GitFields error={error} />
                <PathField error={error} />
              </>
            )}
            <Pages rows={pages} change={setPages} />
            <Registries teamId={project.team_id} chosen={registries} change={setRegistries} />
            <StackFields error={error} />
          </div>
        </details>

        <Problem error={problem ? new Error(problem) : undefined} />
        <Problem error={error} fields={[...shown, ...settings]} />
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
      </Card>
    </form>
  )
}
