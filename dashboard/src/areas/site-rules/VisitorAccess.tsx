import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Environment, Project, Service } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { Window } from '../../ui/Window'
import { useEnvironments, useRefresh } from '../projects/data'
import { nounOf } from '../projects/noun'
import { read } from './parts'
import { type Kind, type Shared, sharedInWords, textOfChoice } from './visitors'

/** One password or sign-in for all apps of a project or an environment, on the project's settings. */
export function VisitorAccess({ project }: { project: Project }) {
  const can = useCan()
  const params = { path: { id: project.id } }
  const chosen = api.useQuery('get', '/projects/{id}/visitor-access', { params })
  const environments = useEnvironments(project.id)
  const place = { team_id: project.team_id, project_id: project.id }
  const own = (environments.data ?? []).filter(({ kind }) => kind !== 'preview')
  return (
    <Section
      title="Who may visit"
      about="Close all apps of an environment with one choice. New apps there are closed from the start. An app with a password of its own keeps it."
    >
      <Load query={chosen}>
        {(all) => (
          <List label="Who may visit">
            <Choice
              name="The whole project"
              chosen={all.project}
              may={can('services.update', place)}
              project={project}
            />
            {own.map((environment) => (
              <Choice
                key={environment.id}
                name={environment.name}
                chosen={
                  all.environments.find((one) => one.environment_id === environment.id)?.access
                }
                above={all.project}
                may={can('services.update', { ...place, environment_id: environment.id })}
                environment={environment}
              />
            ))}
          </List>
        )}
      </Load>
    </Section>
  )
}

type ChoiceProps = {
  name: string
  chosen: Shared
  /** What the project chose, for an environment. */
  above?: Shared
  may: boolean
} & ({ project: Project; environment?: never } | { environment: Environment; project?: never })

function Choice({ name, chosen, above, may, project, environment }: ChoiceProps) {
  const [open, setOpen] = useState(false)
  return (
    <Row title={name} about={textOfChoice(chosen, Boolean(environment), above)}>
      {may && (
        <Button
          look="plain"
          aria-label={`Change who may visit ${name}`}
          onClick={() => setOpen(true)}
        >
          Change
        </Button>
      )}
      {open && (
        <Change
          name={name}
          chosen={chosen}
          project={project?.id}
          environment={environment?.id}
          close={() => setOpen(false)}
        />
      )}
    </Row>
  )
}

type ChangeProps = {
  name: string
  chosen: Shared
  project: string | undefined
  environment: string | undefined
  close: () => void
}

function Change({ name, chosen, project, environment, close }: ChangeProps) {
  const refresh = useRefresh()
  const none = environment ? 'project' : 'open'
  const [kind, setKind] = useState<Kind | 'project'>(chosen?.access ?? none)
  const done = {
    // Forgets the password as soon as the window is closed.
    gcTime: 0,
    onSuccess: async (answer: unknown) => {
      close()
      offerUndo('Saved. It takes a few seconds until visitors notice.', answer)
      await refresh()
    },
  }
  const ofProject = api.useMutation('put', '/projects/{id}/visitor-access', done)
  const ofEnvironment = api.useMutation('put', '/environments/{id}/visitor-access', done)
  const { error, isPending } = project ? ofProject : ofEnvironment
  return (
    <Window
      title={`Who may visit ${name === 'The whole project' ? 'the whole project' : name}?`}
      close={close}
    >
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          const value = read(event)
          const body = {
            access: kind === 'project' ? null : kind,
            ...(kind === 'password' && {
              username: value('username'),
              password: value('password'),
            }),
          }
          if (project) ofProject.mutate({ params: { path: { id: project } }, body })
          if (environment) ofEnvironment.mutate({ params: { path: { id: environment } }, body })
        }}
      >
        <Select
          label="Who gets in"
          value={kind}
          onChange={(event) => setKind(event.target.value as Kind | 'project')}
          hint={HINTS[kind]}
        >
          {environment && <option value="project">As the project says</option>}
          <option value="open">Everyone</option>
          <option value="password">People who know a password</option>
          <option value="sign_in">People who sign in to Podnest</option>
        </Select>
        {kind === 'password' && (
          <>
            <Field
              label="Name"
              name="username"
              required
              autoCapitalize="none"
              autoComplete="off"
              defaultValue={chosen?.username ?? undefined}
              error={error}
            />
            <Field
              label="Password"
              name="password"
              type="password"
              required
              autoComplete="new-password"
              hint="At least 8 characters. Use a long one, because Podnest does not limit how often somebody can try. It cannot be shown again."
              error={error}
            />
          </>
        )}
        <Problem error={error} fields={kind === 'password' ? ['username', 'password'] : []} />
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={isPending}>
            Save
          </Button>
        </div>
      </form>
    </Window>
  )
}

const HINTS = {
  project: 'The choice for the whole project counts here too.',
  open: 'Everyone on the internet can open the apps that have no password or login gate of their own.',
  password: 'Other programs that call the apps need it too, such as webhooks.',
  sign_in:
    'Only people who can see an app in Podnest get in. Other programs that call the apps are refused, such as webhooks.',
}

/** What the environment or project of an app asks of its visitors. */
export function useShared(app: Service) {
  const params = { path: { id: app.id } }
  return api.useQuery('get', '/services/{id}/visitor-access', { params }).data
}

/** On an app, so that its own switches do not say that everyone gets in. */
export function SharedAccess({ app }: { app: Service }) {
  const data = useShared(app)
  if (!data?.shared) return null
  return (
    <p role="note" className="max-w-lg rounded-md border border-line-strong p-3">
      {sharedInWords(data.shared, Boolean(data.environment_id), nounOf(app))}
    </p>
  )
}
