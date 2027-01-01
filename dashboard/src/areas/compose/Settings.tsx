import { useQuery } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { type SubmitEvent, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { List, Row } from '../../ui/Table'
import { AskBeforeLeaving, FreshForm } from '../../ui/unsaved'
import { DeployKey } from '../deploy-keys/DeployKey'
import { DeployHooks } from '../deploys/DeployHooks'
import { domainsOf } from '../domains/data'
import { GitPoll } from '../git-polls/GitPoll'
import { DeployWhen, GitFields } from '../projects/AppFields'
import { BaseImages } from '../projects/RegistryChoice'
import { useRefresh } from '../projects/data'
import { formOf } from '../projects/settings'
import SwarmSetting from '../swarm/SwarmSetting'
import { NoteAndIcon } from '../notes/NoteAndIcon'
import { MoveServer } from '../servers/MoveServer'
import { CodeArea } from './CodeArea'
import {
  editOf,
  type FileRow,
  filesOf,
  moveOf,
  type Pasted,
  pageRows,
  settingsOf,
  textOf,
} from './form'
import { REPOSITORY, Repository, sourceOf, useGit } from './Repository'
import {
  Card,
  Files,
  Pages,
  PathField,
  Registries,
  StackFields,
  useShownSettings,
} from './StackFields'
import { BuildPlace } from '../projects/BuildPlace'

type Props = { service: Service; project: Project }

export default function Settings({ service, project }: Props) {
  const can = useCan()
  const place = {
    team_id: project.team_id,
    project_id: project.id,
    environment_id: service.environment_id,
  }
  const {
    path,
    web,
    open_ports,
    server_folders,
    registries,
    build_on,
    memory_mb,
    timeout_seconds,
  } = settingsOf(service)
  const chosen = {
    path,
    web,
    open_ports,
    server_folders,
    registries,
    build_on,
    memory_mb,
    timeout_seconds,
  }
  // New values from the server, for example after an undo, start the form again.
  const saved = JSON.stringify([service.name, service.source, chosen])
  const [changed, setChanged] = useState(false)
  return (
    <AskBeforeLeaving changed={changed}>
      <DeployKey service={service} project={project} />
      <FreshForm now={service} saved={saved} changed={changed} drop={() => setChanged(false)}>
        {(shown) => (
          <SettingsForm
            service={shown}
            project={project}
            mayEdit={can('services.update', place)}
            setChanged={setChanged}
          />
        )}
      </FreshForm>
      <GitPoll service={service} project={project} />
      <DeployHooks app={service} project={project} />
      <SwarmSetting service={service} mayEdit={can('services.update', place)} />
      <NoteAndIcon app={service} team_id={project.team_id} tile={{ of: ['compose'] }} />
      <MoveServer service={service} team_id={project.team_id} />
      {can('services.delete', place) && <Delete service={service} />}
    </AskBeforeLeaving>
  )
}

type FormProps = {
  service: Service
  project: Project
  mayEdit: boolean
  setChanged: (changed: boolean) => void
}

function SettingsForm({ service, project, mayEdit, setChanged }: FormProps) {
  const settings = settingsOf(service)
  const [pages, setPages] = useState(() => pageRows(settings.web))
  const [registries, setRegistries] = useState(settings.registries ?? [])
  const [pasted, setPasted] = useState<Pasted['shown']>()
  const [files, setFiles] = useState<FileRow[]>([])
  const [problem, setProblem] = useState<string>()
  const repository = useGit(project)
  const domains = useQuery(domainsOf(service.id))
  // The file comes from the other place from now on: Git or this page.
  const [moves, setMoves] = useState(repository.cameBack && service.source?.kind === 'inline')
  const refresh = useRefresh()
  const shownSettings = useShownSettings()
  const save = api.useMutation('patch', '/compose/{id}', {
    // It can hold passwords, like the file that is shown.
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo('Saved. The next deploy uses it.', answer)
      // An undo changes the file too, so it is read again before the next change.
      setPasted(undefined)
      setMoves(false)
      setChanged(false)
      await refresh()
    },
  })
  const show = api.useMutation('post', '/compose/{id}/show', {
    gcTime: 0,
    onSuccess: (answer) => {
      if (!('compose' in answer)) return
      setPasted({ compose: answer.compose, files: answer.files })
      setFiles(Object.entries(answer.files).map(([path, text]) => ({ path, text })))
      // The answer is only needed here.
      show.reset()
    },
  })
  const { error } = save
  const { source } = service
  const git = source?.kind === 'git' || source?.kind === 'github'
  const toGit = moves && !git
  const toPaste = moves && git

  const send = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault()
    const form = event.currentTarget
    const next = filesOf(files)
    setProblem(next.problem)
    if (next.problem) return
    const text = pasted && {
      compose: textOf(form, 'compose'),
      files: next.files,
      shown: pasted,
    }
    const filled = formOf(form)
    const body = toGit
      ? moveOf(service, filled, pages, registries, {
          source: sourceOf(filled, repository.connection),
        })
      : toPaste
        ? moveOf(service, filled, pages, registries, {
            compose: textOf(form, 'compose'),
            files: next.files,
          })
        : editOf(service, filled, pages, registries, text)
    if (body) save.mutate({ params: { path: { id: service.id } }, body })
  }

  const changePages = (next: typeof pages) => {
    setPages(next)
    if (next.length < pages.length) setChanged(true)
  }
  const changeFiles = (next: FileRow[]) => {
    setFiles(next)
    if (next.length < files.length) setChanged(true)
  }

  const own = toGit
    ? REPOSITORY
    : git && !moves
      ? [...REPOSITORY, 'tag_pattern', 'watch_paths']
      : pasted || toPaste
        ? ['compose']
        : []
  return (
    <form onSubmit={send} onChange={() => setChanged(true)}>
      <fieldset
        disabled={!mayEdit}
        className="grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_26rem]"
      >
        <Card>
          <Field label="Name" name="name" required defaultValue={service.name} error={error} />
          {toGit && (
            <>
              <Repository
                project={project}
                here={`/compose/${service.id}/settings`}
                git={repository}
                error={error}
              />
              <GitFields error={error} noun="project" />
              <PathField error={error} />
            </>
          )}
          {toPaste && (
            <>
              <CodeArea label="Compose file" name="compose" required rows={16} error={error} />
              <Files rows={files} change={changeFiles} />
            </>
          )}
          {git && !moves && (
            <>
              <Field
                label="Repository"
                name="repo"
                required
                autoCapitalize="none"
                defaultValue={source.repo ?? ''}
                error={error}
              />
              <GitFields source={source} error={error} noun="project" />
              <PathField path={settings.path} error={error} />
              <DeployWhen source={source} error={error} />
              {pasted && <Files git rows={files} change={changeFiles} />}
            </>
          )}
          {!moves && mayEdit && !pasted && (
            <div className="flex flex-col items-start gap-2">
              <p>{git ? 'Files of its own' : 'Compose file'}</p>
              <p className="text-muted">
                {git && 'They are used together with those from the repository. '}
                {git ? 'They' : 'It'} can hold passwords, so it is written to the history who opens{' '}
                {git ? 'them' : 'it'}.
              </p>
              <Button
                look="plain"
                disabled={show.isPending}
                onClick={() => show.mutate({ params: { path: { id: service.id } } })}
              >
                {git ? 'Open its files' : 'Open the Compose file'}
              </Button>
              <Problem error={show.error} />
            </div>
          )}
          {pasted && !git && !moves && (
            <>
              <CodeArea
                label="Compose file"
                name="compose"
                required
                rows={16}
                defaultValue={pasted.compose}
                error={error}
              />
              <Files rows={files} change={changeFiles} />
            </>
          )}
          {mayEdit && (
            <Button
              look="plain"
              className="self-start"
              onClick={() => {
                setFiles([])
                setPasted(undefined)
                setMoves(!moves)
              }}
            >
              {moves
                ? 'Keep it where it is'
                : git
                  ? 'Paste the file in instead'
                  : 'Take the file from Git instead'}
            </Button>
          )}
          <Pages
            rows={pages}
            change={changePages}
            domains={domains.data?.items.map(({ host }) => host)}
          />
          <Registries teamId={project.team_id} chosen={registries} change={setRegistries} />
          <BaseImages teamId={project.team_id} saved={settings.base_images ?? []} />
          <BuildPlace
            saved={settings.build_on ?? 'server'}
            github={false}
            teamId={project.team_id}
            runsOn={service.server_id}
            error={error}
          />
        </Card>
        <Card>
          <StackFields settings={settings} error={error} />
          <Problem error={problem ? new Error(problem) : undefined} />
          <Problem error={error} fields={['name', 'build_on', ...own, ...shownSettings]} />
          {mayEdit && (
            <Button type="submit" disabled={save.isPending} className="self-start">
              Save settings
            </Button>
          )}
        </Card>
      </fieldset>
    </form>
  )
}

function Delete({ service }: { service: Service }) {
  const [asking, setAsking] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/compose/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${service.name} was deleted.`, answer)
      // First away from here, because this page is gone when it is read again.
      await navigate({
        to: `/projects/${service.project_id}`,
        search: { environment: service.environment_id },
        ignoreBlocker: true,
      })
      await refresh()
    },
  })
  return (
    <List>
      <Row
        title="Delete this Compose project"
        about="All its services stop, and its addresses no longer answer."
      >
        <Button look="danger" onClick={() => setAsking(true)}>
          Delete Compose project
        </Button>
      </Row>
      {asking && (
        <Confirm
          look="danger"
          title={`Delete the Compose project ${service.name}?`}
          action="Delete Compose project"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: service.id } } })}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p>
            All its services stop, and its addresses no longer answer. Its data stays, and you can
            bring it back for 7 days.
          </p>
        </Confirm>
      )}
    </List>
  )
}
