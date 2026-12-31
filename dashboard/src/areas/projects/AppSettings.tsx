import { useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { AppSettings as Settings, Project, Service } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { DeployHooks } from '../deploys/DeployHooks'
import { AppCopies } from '../copies/AppCopies'
import { AppTags } from '../tags/AppTags'
import { AppFields, DeployWhen, GIT, GitFields, SETTINGS } from './AppFields'
import { BuildPlace } from './BuildPlace'
import { useRefresh } from './data'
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
  const saved = JSON.stringify([app.name, app.source, app.settings])
  return (
    <>
      <SettingsForm key={saved} app={app} mayEdit={can('services.update', place)} />
      <DeployHooks app={app} project={project} />
      <AppTags app={app} project={project} />
      <AppCopies app={app} project={project} />
      {can('services.delete', place) && <Delete app={app} />}
    </>
  )
}

function SettingsForm({ app, mayEdit }: { app: Service; mayEdit: boolean }) {
  const refresh = useRefresh()
  const save = api.useMutation('patch', '/services/{id}', {
    onSuccess: async (answer) => {
      offerUndo('Saved. The next deploy uses it.', answer)
      await refresh()
    },
  })
  const { error } = save
  const kind = app.source?.kind
  const connected = kind === 'github' && Boolean(app.source?.connection_id)
  const settings = app.settings as Settings
  const git = kind === 'git' || kind === 'github'
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        const body = editOf(app, formOf(event.currentTarget))
        if (body) save.mutate({ params: { path: { id: app.id } }, body })
      }}
    >
      <fieldset disabled={!mayEdit} className="flex max-w-lg flex-col gap-4">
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
        {git && <GitFields source={app.source ?? undefined} error={error} />}
        {git && app.source && <DeployWhen source={app.source} error={error} />}
        {(connected || settings.build_on === 'github') && (
          <BuildPlace
            saved={settings.build_on ?? 'server'}
            appId={connected ? app.id : undefined}
            error={error}
          />
        )}
        <AppFields settings={settings} error={error} builds={kind !== 'image'} />
        <Problem error={error} fields={['name', 'repo', ...GIT, ...SETTINGS]} />
        {mayEdit && (
          <Button type="submit" disabled={save.isPending} className="self-start">
            Save settings
          </Button>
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
      await navigate({ to: `/projects/${app.project_id}` })
      await refresh()
    },
  })
  return (
    <section aria-labelledby="delete" className="flex flex-col items-start gap-3">
      <h2 id="delete" className="font-medium">
        Delete this app
      </h2>
      <p className="text-muted">It stops, and its address no longer answers.</p>
      <Button look="plain" onClick={() => setOpen(true)}>
        Delete app
      </Button>
      {open && (
        <Confirm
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
    </section>
  )
}
