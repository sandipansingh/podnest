import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router'
import { useMutation, type UseQueryResult } from '@tanstack/react-query'
import { Check, ChevronRight, GitBranch, KeyRound, Rocket } from 'lucide-react'
import { type SubmitEvent, useState } from 'react'
import { useCan } from '../../api/access'
import { ApiError, api, client } from '../../api/client'
import type { AppDefaults, Connection, Environment, Project, SourceSpec } from '../../api/schema'
import { Button, buttonLook, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Select, TextArea } from '../../ui/fields'
import { AppFields, GitFields, SETTINGS } from './AppFields'
import { BuildPlace } from './BuildPlace'
import { KeyComesNext } from '../deploy-keys/DeployKey'
import { DropFiles, type Ready } from '../deploys/DropFiles'
import type { Picked } from '../deploys/pack'
import { sendFiles } from '../deploys/send'
import { type Created, createApp, type Plan, type Steps } from './create'
import { LOCAL_SERVER } from '../domains/tunnel'
import { useEnvironments, useRefresh } from './data'
import { EnvFileNotes } from './EnvFileNotes'
import { readEnvFile } from './env-file'
import { newText } from './dockerfile'
import { FieldGroup, Pick } from './parts'
import { DockerfileField } from './PastedDockerfile'
import { RegistryChoice } from './RegistryChoice'
import { ServerChoice } from './ServerChoice'
import { type Form, formOf, settingsOf } from './settings'
import { connectedSource, gitSource, isOverSsh } from './source'
import { Trail } from './tabs'

export default function NewApp() {
  const { projectId = '' } = useParams({ strict: false })
  const project = api.useQuery('get', '/projects/{id}', { params: { path: { id: projectId } } })
  const environments = useEnvironments(projectId)
  const { environment } = useSearch({ strict: false }) as { environment?: string }
  const defaults = api.useQuery(
    'get',
    '/teams/{id}/app-defaults',
    { params: { path: { id: project.data?.team_id ?? '' } } },
    { enabled: project.data !== undefined },
  )
  const can = useCan()
  return (
    <Load query={project}>
      {(inside) => (
        <div>
          <Trail
            steps={[
              { to: '/projects', title: 'Projects' },
              {
                to: `/projects/${inside.id}`,
                title: inside.name,
                ...(environment && { search: { environment } }),
              },
            ]}
          />
          <Screen
            title="New app"
            about={
              <>
                From your code or a finished image to a live address. Several services in one file?{' '}
                <Link
                  to={`/compose/new/${inside.id}`}
                  search={environment ? { environment } : {}}
                  className="underline"
                >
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
                  <Load query={defaults}>
                    {(found) => (
                      <NewAppForm
                        project={inside}
                        environments={allowed}
                        chosen={environment}
                        defaults={found}
                      />
                    )}
                  </Load>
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

const steps = (files: Picked[] | undefined, onPart: (part: number) => void): Steps => ({
  create: async (app: Plan['app']) => {
    const { data } = await client.POST('/services', { body: app })
    return (data as { id: string }).id
  },
  setVar: (id: string, body: Plan['vars'][number]) =>
    client.POST('/services/{id}/env-vars', { params: { path: { id } }, body }),
  makeKey: (id: string) => client.POST('/services/{id}/deploy-key', { params: { path: { id } } }),
  deploy: (id: string) =>
    files
      ? sendFiles(id, files, onPart)
      : client.POST('/services/{id}/deploys', { params: { path: { id } }, body: {} }),
})

type FormProps = {
  project: Project
  environments: Environment[]
  /** The ID of the environment that the person came from. */
  chosen: string | undefined
  defaults: AppDefaults
}

function NewAppForm({ project, environments, chosen, defaults }: FormProps) {
  const [kind, setKind] = useState<'git' | 'image' | 'inline' | 'upload'>('git')
  const [ready, setReady] = useState<Ready>()
  const [part, setPart] = useState<number>()
  const [noFiles, setNoFiles] = useState(false)
  const [repo, setRepo] = useState('')
  const search: { connection?: string } = useSearch({ strict: false })
  const [connectionId, setConnectionId] = useState(search.connection ?? '')
  const connections = api.useQuery('get', '/connections', { params: { query: { limit: 100 } } })
  const usable = connections.data?.items.filter(
    (one) => one.kind === 'git' && one.team_id === project.team_id,
  )
  const connection = usable?.find((one) => one.id === connectionId)
  const [more, setMore] = useState(false)
  const [envText, setEnvText] = useState('')
  const [envProblem, setEnvProblem] = useState<string>()
  const navigate = useNavigate()
  const refresh = useRefresh()
  const can = useCan()

  const appPage = (id: string) => `/projects/${project.id}/apps/${id}`
  const create = useMutation<Created, Error, Plan>({
    // It holds env vars, and a Dockerfile can have passwords too.
    gcTime: 0,
    mutationFn: (plan) =>
      createApp(plan, steps(kind === 'upload' ? ready?.files : undefined, setPart)),
    onSettled: () => setPart(undefined),
    onError: (error) => {
      if (error instanceof ApiError && MORE.includes(error.field ?? '')) setMore(true)
    },
    onSuccess: () => void refresh(),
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
    if (kind === 'upload' || kind === 'inline') return { kind }
    const written = form.repo ?? ''
    if (kind === 'image') {
      return { kind, repo: written, connection_id: form.connection_id || null }
    }
    const found = connection ? connectedSource(written, connection) : gitSource(written)
    return {
      ...found,
      branch: form.branch || found.branch || null,
      root_dir: form.root_dir || found.root_dir || '',
    }
  }

  const send = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault()
    if (kind === 'upload' && !ready) {
      setNoFiles(true)
      return
    }
    const form = formOf(event.currentTarget)
    const dockerfile = newText(new FormData(event.currentTarget).get('dockerfile'), undefined)
    const { vars, problem } = readEnvFile(form.env ?? '')
    setEnvProblem(problem)
    if (problem) return
    const deploy = (event.nativeEvent as unknown as { submitter?: HTMLElement }).submitter
    const environment_id = form.environment_id ?? environments[0]!.id
    const settings = Object.fromEntries(
      // An empty field that has a default in this team says that the app has no limit.
      Object.entries(settingsOf(form)).filter(
        ([name, value]) => value !== null || (name === 'cpu_milli' && defaults.cpu_milli),
      ),
    ) as unknown as Plan['app']['settings']
    const plan: Plan = {
      app: {
        environment_id,
        kind: 'app',
        name: form.name ?? '',
        source: sourceOf(form),
        ...(dockerfile !== undefined && { dockerfile }),
        settings,
        ...(form.server_id && { server_id: form.server_id }),
      },
      vars,
      deploy: deploy?.dataset.deploy !== 'no',
    }
    create.mutate(plan, {
      // Here, so that nobody who has left this page is taken away from another one.
      onSuccess: ({ id, failed, needsKey }) => {
        if (!failed) void navigate({ to: appPage(id) + (needsKey ? '/settings' : '') })
      },
    })
  }

  const overSsh = kind === 'git' && !connection && isOverSsh(gitSource(repo))
  const made = create.data
  if (made?.failed) {
    return (
      <Panel>
        <div className="flex flex-col items-start gap-4">
          <p>The app was created, but {made.failed} did not work.</p>
          <Problem error={made.problem} />
          <Link to={appPage(made.id)} className={buttonLook('plain')}>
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
  const fields = [
    'name',
    'repo',
    'server_id',
    ...(kind === 'image' ? ['connection_id'] : []),
    ...(kind === 'inline' ? ['dockerfile'] : []),
    ...MORE,
  ]
  return (
    <form
      className="grid grid-cols-1 items-start gap-6 lg:grid-cols-[minmax(0,1fr)_24rem]"
      onSubmit={send}
    >
      <div className="flex min-w-0 flex-col gap-6">
        <fieldset className="min-w-0">
          <legend className="mb-3 font-medium">Where it comes from</legend>
          <div className="grid gap-4 max-md:gap-2 md:grid-cols-2">
            <Pick
              name="kind"
              mark="github"
              title="Git repository"
              about="GitHub, or any other Git host"
              checked={kind === 'git'}
              choose={() => setKind('git')}
            />
            <Pick
              name="kind"
              mark="image"
              title="Docker image"
              about="It is built already"
              checked={kind === 'image'}
              choose={() => setKind('image')}
            />
            <Pick
              name="kind"
              mark="image"
              title="Dockerfile"
              about="Paste its text, without Git"
              checked={kind === 'inline'}
              choose={() => setKind('inline')}
            />
            {mayDeploy && (
              <Pick
                name="kind"
                mark="upload"
                title="Your files"
                about="A folder or zip on this computer"
                checked={kind === 'upload'}
                choose={() => setKind('upload')}
              />
            )}
          </div>
        </fieldset>

        {kind === 'upload' ? (
          <div className="flex flex-col gap-3">
            <DropFiles
              ready={ready}
              change={(next) => {
                setReady(next)
                setNoFiles(false)
              }}
              part={part}
            />
            {noFiles && <Problem error={new Error('Choose the files of the app first.')} />}
          </div>
        ) : (
          <Panel>
            {kind === 'inline' ? (
              <DockerfileField error={create.error} />
            ) : kind === 'image' ? (
              <div className="flex flex-col gap-5">
                <Field
                  key="image"
                  label="Image"
                  name="repo"
                  required
                  autoCapitalize="none"
                  placeholder="nginx:1.29"
                  error={create.error}
                />
                <RegistryChoice teamId={project.team_id} error={create.error} />
              </div>
            ) : (
              <div className="flex flex-col gap-5">
                <Account
                  project={project}
                  here={`/projects/${project.id}/new-app${chosen ? `?environment=${chosen}` : ''}`}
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
                  autoComplete="off"
                  placeholder={connection ? 'Find a repository' : 'https://github.com/owner/name'}
                  hint={
                    connection
                      ? 'Name private Git submodules under More settings.'
                      : 'An address, or owner/name for GitHub.'
                  }
                  error={create.error}
                />
                {overSsh && <KeyComesNext />}
                {connection && <Repos query={repos} written={repo} choose={setRepo} />}
                <BuildPlace
                  key={connection?.provider}
                  github={connection?.provider === 'github'}
                  teamId={project.team_id}
                  runsOn={LOCAL_SERVER}
                  error={create.error}
                />
              </div>
            )}
          </Panel>
        )}

        {mayAddVars && (
          <Panel>
            <TextArea
              label="Env vars"
              name="env"
              onChange={(event) => setEnvText(event.target.value)}
              placeholder="NAME=value"
              hint="One on each line, or the text of a .env file. They are saved as secrets."
            />
            <EnvFileNotes text={envText} />
            {envProblem && <Problem error={new Error(envProblem)} />}
          </Panel>
        )}

        <details
          open={more}
          onToggle={(event) => setMore(event.currentTarget.open)}
          // A field that is wrong must not stay hidden.
          onInvalidCapture={() => setMore(true)}
          className="group"
        >
          <summary className="flex cursor-pointer list-none items-center gap-2 rounded-lg border border-line bg-panel px-5 py-3 transition-colors hover:bg-raised">
            <ChevronRight size={16} className="text-muted group-open:rotate-90" />
            <span className="font-medium">More settings</span>
            <span className="text-muted max-md:hidden">Build, start and limits</span>
          </summary>
          <div className="mt-6 flex flex-col gap-6">
            {kind === 'git' && (
              <FieldGroup title="Code">
                <GitFields
                  error={create.error}
                  branches={(known && branches.data?.items.map((one) => one.name)) || []}
                />
              </FieldGroup>
            )}
            <AppFields
              key={kind === 'inline' ? 'pasted' : 'code'}
              teamId={project.team_id}
              error={create.error}
              builds={kind !== 'image'}
              pasted={kind === 'inline'}
              settings={{ ...defaults, memory_mb: defaults.memory_mb ?? 512 }}
            />
          </div>
        </details>
      </div>

      <div className="lg:sticky lg:top-20">
        <Panel>
          <div className="flex flex-col gap-5">
            <Field
              label="Name"
              name="name"
              required
              placeholder="Web"
              hint="It is also the start of its address."
              error={create.error}
            />
            {environments.length > 1 && (
              <Select label="Environment" name="environment_id" defaultValue={chosen}>
                {environments.map((environment) => (
                  <option key={environment.id} value={environment.id}>
                    {environment.name}
                  </option>
                ))}
              </Select>
            )}
            <ServerChoice teamId={project.team_id} error={create.error} />
            <p className="text-muted">
              Files that the app writes to its own disk are lost with the next deploy. Add a volume
              to keep them.
            </p>
            <Problem error={create.error} fields={fields} />
            <div className="flex flex-col gap-2 border-t border-line pt-5">
              {overSsh ? (
                <Button look="go" type="submit" disabled={create.isPending}>
                  <KeyRound size={16} />
                  Create and show the key
                </Button>
              ) : (
                mayDeploy && (
                  <Button look="go" type="submit" disabled={create.isPending}>
                    <Rocket size={16} />
                    Create and deploy
                  </Button>
                )
              )}
              {kind !== 'upload' && !overSsh && (
                <Button type="submit" look="plain" data-deploy="no" disabled={create.isPending}>
                  Create without deploying
                </Button>
              )}
            </div>
          </div>
        </Panel>
      </div>
    </form>
  )
}

/** So many fit without a second bar to scroll. */
const SHOWN = 6

/** What the connection can read, by what is written in the field above. */
function Repos(props: {
  query: UseQueryResult<{ items: { name: string }[] }>
  written: string
  choose: (name: string) => void
}) {
  const wanted = props.written.trim().toLowerCase()
  return (
    <Load query={props.query}>
      {({ items }) => {
        const found = items.filter(({ name }) => name.toLowerCase().includes(wanted))
        if (found.length === 0) {
          return <p className="text-muted">The connection shows no repository with this name.</p>
        }
        return (
          <>
            <ul
              aria-label="Repositories"
              className="divide-y divide-line overflow-hidden rounded-md border border-line"
            >
              {found.slice(0, SHOWN).map(({ name }) => (
                <li key={name}>
                  <button
                    type="button"
                    aria-pressed={name === props.written}
                    className="flex w-full cursor-pointer items-center gap-3 bg-raised px-4 py-3 text-left font-medium wrap-anywhere transition-colors hover:bg-selected aria-pressed:bg-selected"
                    onClick={() => props.choose(name)}
                  >
                    <GitBranch size={16} className="shrink-0 text-muted" />
                    <span className="min-w-0 flex-1">{name}</span>
                    {name === props.written && <Check size={16} />}
                  </button>
                </li>
              ))}
            </ul>
            {found.length > SHOWN && (
              <p className="text-muted">
                And {found.length - SHOWN} more. Write a part of the name to find one.
              </p>
            )}
          </>
        )
      }}
    </Load>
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
  const mayConnect = !github && can('connections.create', { team_id: project.team_id })
  return (
    <>
      {connections.length > 0 && (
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
      )}
      {(mayConnect || connections.length === 0) && (
        <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-3 rounded-md border border-line bg-raised px-4 py-3">
          <div>
            <p className="font-medium">Is it private?</p>
            <p className="text-muted">
              {mayConnect
                ? 'Connect GitHub, and choose what Podnest may read.'
                : can('connections.read', { team_id: project.team_id })
                  ? 'An Owner of the team can connect its Git host.'
                  : 'Your role cannot use the connections of this team. An Owner can choose the repository for you.'}
            </p>
          </div>
          {mayConnect && (
            <Link
              to="/connect"
              search={{ team: project.team_id, next: here }}
              className={buttonLook('plain')}
            >
              Connect GitHub
            </Link>
          )}
        </div>
      )}
    </>
  )
}
