import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router'
import { type SubmitEvent, useState } from 'react'
import { useCan } from '../../api/access'
import { ApiError, api, client } from '../../api/client'
import type { Environment, NewCompose as New, Project } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Check, Select, TextArea } from '../../ui/fields'
import { GitFields } from '../projects/AppFields'
import { useAskFirst } from '../projects/AskFirst'
import { BaseImages } from '../projects/RegistryChoice'
import { useEnvironments, useRefresh } from '../projects/data'
import { readEnvFile } from '../projects/env-file'
import { ServerChoice } from '../projects/ServerChoice'
import { formOf } from '../projects/settings'
import { Trail } from '../projects/tabs'
import { CodeArea } from './CodeArea'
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
import { KeyComesNext } from '../deploy-keys/DeployKey'
import { isOverSsh } from '../projects/source'
import { REPOSITORY, Repository, sourceOf, useGit } from './Repository'

export default function NewCompose() {
  const { projectId = '' } = useParams({ strict: false })
  const project = api.useQuery('get', '/projects/{id}', { params: { path: { id: projectId } } })
  const environments = useEnvironments(projectId)
  const { environment } = useSearch({ strict: false }) as { environment?: string }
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
                  <NewForm project={inside} environments={allowed} chosen={environment} />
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
const MORE = [...REPOSITORY.slice(1), 'web', 'registries', 'base_images', ...SETTINGS]

/** The project is there. Its deploy or its deploy key did not work if there is `failed`. */
type Made = { id: string; failed?: unknown; needsKey?: boolean }

type FormProps = {
  project: Project
  environments: Environment[]
  /** The ID of the environment that the person came from. */
  chosen: string | undefined
}

function NewForm({ project, environments, chosen }: FormProps) {
  const git = useGit(project)
  const [kind, setKind] = useState<'paste' | 'git'>(git.cameBack ? 'git' : 'paste')
  const [pages, setPages] = useState<PageRow[]>([])
  const [files, setFiles] = useState<FileRow[]>([])
  const [registries, setRegistries] = useState<string[]>([])
  const [more, setMore] = useState(false)
  const [problem, setProblem] = useState<string>()
  const navigate = useNavigate()
  const refresh = useRefresh()
  const can = useCan()
  const settings = useShownSettings()

  const [made, setMade] = useState<Made>()
  const create = useAskFirst<{ body: New; deploy: boolean }>({
    title: 'Create it like this?',
    action: 'Create anyway',
    // Fails only if there is no project, so trying again never makes a second one.
    send: async ({ body, deploy }, plan) => {
      const { data } = await client
        .POST('/compose', { params: { query: { plan } }, body })
        .catch((error: unknown) => {
          if (error instanceof ApiError && MORE.includes(error.field ?? '')) setMore(true)
          throw error
        })
      if (plan) return data
      const { id } = data as { id: string }
      const needsKey = isOverSsh(body.source)
      try {
        if (needsKey) {
          // A person has to add it at the Git host before the first deploy.
          await client.POST('/services/{id}/deploy-key', { params: { path: { id } } })
          return { id, needsKey }
        }
        if (deploy) {
          await client.POST('/services/{id}/deploys', { params: { path: { id } }, body: {} })
        }
        return { id }
      } catch (failed) {
        return { id, failed, needsKey }
      }
    },
    done: async (answer) => {
      const { id, failed, needsKey } = answer as Made
      setMade({ id, failed, needsKey })
      if (!failed) await navigate({ to: `/compose/${id}${needsKey ? '/settings' : ''}` })
      await refresh()
    },
  })

  const send = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault()
    const form = formOf(event.currentTarget)
    const env = readEnvFile(form.env ?? '')
    const next = filesOf(files)
    const wrong = env.problem ? `Values: ${env.problem}` : next.problem
    setProblem(wrong)
    if (wrong) return
    const submitter = (event.nativeEvent as unknown as { submitter?: HTMLElement }).submitter
    const body: New = {
      environment_id: form.environment_id ?? environments[0]!.id,
      name: form.name ?? '',
      ...(form.server_id && { server_id: form.server_id }),
      env: Object.fromEntries(env.vars.map(({ name, value }) => [name, value])),
      files: next.files,
      ...choicesOf(form, pages, registries),
    }
    if (kind === 'paste') {
      body.compose = textOf(event.currentTarget, 'compose')
    } else {
      body.path = form.path || null
      body.source = sourceOf(form, git.connection)
    }
    create.ask({ body, deploy: submitter?.dataset.deploy !== 'no' })
  }

  if (made?.failed) {
    return (
      <Panel>
        <div className="flex flex-col items-start gap-3">
          <p>
            The project was created, but{' '}
            {made.needsKey ? 'there is no deploy key yet.' : 'the deploy did not start.'}
          </p>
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
  const shown = ['name', 'server_id', ...(kind === 'git' ? REPOSITORY : ['compose'])]
  const overSsh = kind === 'git' && git.overSsh
  return (
    <form className="grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_26rem]" onSubmit={send}>
      <Card>
        <Field label="Name" name="name" required error={error} />
        {environments.length > 1 && (
          <Select label="Environment" name="environment_id" defaultValue={chosen}>
            {environments.map((environment) => (
              <option key={environment.id} value={environment.id}>
                {environment.name}
              </option>
            ))}
          </Select>
        )}
        <ServerChoice teamId={project.team_id} error={error} />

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
            <CodeArea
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
            <Repository
              project={project}
              here={`/compose/new/${project.id}${chosen ? `?environment=${chosen}` : ''}`}
              git={git}
              error={error}
            />
            {overSsh && <KeyComesNext />}
            <Files git rows={files} change={setFiles} />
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
                <GitFields error={error} noun="project" />
                <PathField error={error} />
              </>
            )}
            <Pages rows={pages} change={setPages} />
            <Registries teamId={project.team_id} chosen={registries} change={setRegistries} />
            <BaseImages teamId={project.team_id} saved={[]} />
            <StackFields error={error} />
          </div>
        </details>

        <Problem error={problem ? new Error(problem) : undefined} />
        <Problem error={error} fields={[...shown, ...settings]} />
        <div className="flex flex-wrap gap-2">
          {overSsh ? (
            <Button look="go" type="submit" disabled={create.pending}>
              Create and show the key
            </Button>
          ) : (
            <>
              {mayDeploy && (
                <Button look="go" type="submit" disabled={create.pending}>
                  Create and deploy
                </Button>
              )}
              <Button type="submit" look="plain" data-deploy="no" disabled={create.pending}>
                Create without deploying
              </Button>
            </>
          )}
        </div>
        {create.question}
      </Card>
    </form>
  )
}
