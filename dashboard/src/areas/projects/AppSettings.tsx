import { useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { AppSettings as Settings, EditService, Project, Service } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { AskBeforeLeaving, FreshForm } from '../../ui/unsaved'
import { DeployKey } from '../deploy-keys/DeployKey'
import { DeployHooks } from '../deploys/DeployHooks'
import { DeployAfter } from '../deploy-waits/DeployAfter'
import { DeployWait } from '../deploy-waits/DeployWait'
import { GitPoll } from '../git-polls/GitPoll'
import { AppCopies } from '../copies/AppCopies'
import { NoteAndIcon } from '../notes/NoteAndIcon'
import { MoveServer } from '../servers/MoveServer'
import { AppTags } from '../tags/AppTags'
import { marksOf } from '../map/more'
import { AppFields, DeployWhen, GIT, GitFields, SETTINGS } from './AppFields'
import { BuildPlace } from './BuildPlace'
import { useRefresh } from './data'
import { DockerSettings } from './DockerSettings'
import { GraphicsCards } from './GraphicsCards'
import { HostNetwork } from './HostNetwork'
import { newText } from './dockerfile'
import { DeletePart, FieldGroup } from './parts'
import { SavedDockerfile } from './PastedDockerfile'
import { Ports } from './Ports'
import { RegistryChoice } from './RegistryChoice'
import { editOf, formOf } from './settings'

type Props = { app: Service; project: Project }

export default function AppSettings({ app, project }: Props) {
  const can = useCan()
  const place = {
    team_id: project.team_id,
    project_id: project.id,
    environment_id: app.environment_id,
  }
  // New values from the server, for example after an undo, start the form again.
  const settings = { ...(app.settings as Partial<Settings>), docker: undefined }
  const saved = JSON.stringify([app.name, app.source, settings])
  const [changed, setChanged] = useState(false)
  return (
    <AskBeforeLeaving changed={changed}>
      <DeployKey service={app} project={project} />
      <FreshForm now={app} saved={saved} changed={changed} drop={() => setChanged(false)}>
        {(shown) => (
          <SettingsForm
            app={shown}
            teamId={project.team_id}
            mayEdit={can('services.update', place)}
            changed={changed}
            setChanged={setChanged}
          />
        )}
      </FreshForm>
      <Ports app={app} project={project} />
      <DockerSettings app={app} project={project} />
      <GraphicsCards app={app} project={project} />
      <HostNetwork app={app} project={project} />
      <GitPoll service={app} project={project} />
      <DeployWait app={app} project={project} />
      <DeployAfter app={app} project={project} />
      <DeployHooks app={app} project={project} />
      <NoteAndIcon app={app} team_id={project.team_id} tile={{ of: marksOf(app) }} />
      <AppTags app={app} project={project} />
      <AppCopies app={app} project={project} />
      <MoveServer service={app} team_id={project.team_id} />
      {can('services.delete', place) && <Delete app={app} />}
    </AskBeforeLeaving>
  )
}

type FormProps = {
  app: Service
  teamId: string
  mayEdit: boolean
  /** It has something that is not saved. */
  changed: boolean
  setChanged: (changed: boolean) => void
}

function SettingsForm({ app, teamId, mayEdit, changed, setChanged }: FormProps) {
  const refresh = useRefresh()
  // The text of a pasted Dockerfile, once somebody has opened it.
  const [shown, setShown] = useState<string>()
  const save = api.useMutation('patch', '/services/{id}', {
    // A Dockerfile can hold passwords.
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo('Saved. The next deploy uses it.', answer)
      // An undo changes the text too, so it is read again before the next change.
      setShown(undefined)
      setChanged(false)
      await refresh()
    },
  })
  const { error } = save
  const [same, setSame] = useState(false)
  const kind = app.source?.kind
  const connected = kind === 'github' && Boolean(app.source?.connection_id)
  const settings = app.settings as Settings
  const git = kind === 'git' || kind === 'github'
  const pasted = kind === 'inline'
  const bodyOf = (form: HTMLFormElement): EditService | undefined => {
    const edit = editOf(app, formOf(form))
    const dockerfile = newText(new FormData(form).get('dockerfile'), shown)
    return dockerfile === undefined ? edit : { ...edit, dockerfile }
  }
  return (
    <form
      onChange={(event) => {
        setChanged(Boolean(bodyOf(event.currentTarget)))
        setSame(false)
      }}
      onSubmit={(event) => {
        event.preventDefault()
        const body = bodyOf(event.currentTarget)
        setSame(!body)
        if (body) save.mutate({ params: { path: { id: app.id } }, body })
      }}
    >
      <fieldset disabled={!mayEdit} className="flex min-w-0 flex-col gap-6">
        <FieldGroup title="General">
          <Field label="Name" name="name" required defaultValue={app.name} error={error} />
          {(git || kind === 'image') && (
            <Field
              label={git ? 'Repository' : 'Image'}
              name="repo"
              required
              autoCapitalize="none"
              defaultValue={app.source?.repo ?? ''}
              error={error}
            />
          )}
          {kind === 'image' && (
            <RegistryChoice teamId={teamId} saved={app.source?.connection_id} error={error} />
          )}
          {pasted && (
            <div className="@xl:col-span-2">
              <SavedDockerfile
                app={app}
                mayEdit={mayEdit}
                shown={shown}
                change={setShown}
                error={error}
              />
            </div>
          )}
          {git && <GitFields source={app.source ?? undefined} error={error} />}
          {git && app.source && (
            <DeployWhen
              source={app.source}
              byHand={settings.deploy_by_hand ?? false}
              error={error}
            />
          )}
          {kind !== 'image' && (
            <BuildPlace
              saved={settings.build_on ?? 'server'}
              appId={connected ? app.id : undefined}
              github={connected}
              teamId={teamId}
              runsOn={app.server_id}
              error={error}
            />
          )}
        </FieldGroup>
        <AppFields
          teamId={teamId}
          app={{ ...app, team_id: teamId }}
          settings={settings}
          error={error}
          builds={kind !== 'image'}
          pasted={pasted}
        />
        {mayEdit && (
          <div className="sticky bottom-4 flex flex-wrap items-center justify-between gap-x-4 gap-y-2 rounded-lg border border-line-strong bg-raised px-5 py-3 shadow-over">
            <output className="text-muted">
              {same ? 'Nothing is different.' : 'The next deploy uses what you save.'}
            </output>
            <Button type="submit" look={changed ? 'main' : 'plain'} disabled={save.isPending}>
              Save settings
            </Button>
            <Problem
              error={error}
              fields={[
                'name',
                'repo',
                ...(kind === 'image' ? ['connection_id'] : []),
                ...(shown === undefined ? [] : ['dockerfile']),
                ...GIT,
                ...SETTINGS,
              ]}
            />
          </div>
        )}
      </fieldset>
    </form>
  )
}

function Delete({ app }: { app: Service }) {
  const [open, setOpen] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/services/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${app.name} was deleted.`, answer)
      // First away from here, because this page is gone when it is read again.
      await navigate({
        to: `/projects/${app.project_id}`,
        search: { environment: app.environment_id },
        ignoreBlocker: true,
      })
      await refresh()
    },
  })
  return (
    <>
      <DeletePart
        title="Delete this app"
        what="It stops, and its address no longer answers."
        action="Delete app"
        onClick={() => setOpen(true)}
      />
      {open && (
        <Confirm
          look="danger"
          title={`Delete the app ${app.name}?`}
          action="Delete app"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: app.id } } })}
          close={() => {
            remove.reset()
            setOpen(false)
          }}
        >
          <p>It stops, and its address no longer answers. You can bring it back for 7 days.</p>
        </Confirm>
      )}
    </>
  )
}
