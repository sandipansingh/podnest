import { useNavigate } from '@tanstack/react-router'
import { type ReactNode, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Environment, Project } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { CopyEnvironment, ProjectCopies } from '../copies/ProjectCopies'
import { useEnvironments, useRefresh } from './data'

export default function ProjectSettings({ project }: { project: Project }) {
  const can = useCan()
  const place = { team_id: project.team_id, project_id: project.id }
  return (
    <>
      {can('projects.update', place) && <Rename project={project} />}
      <Environments project={project} />
      <ProjectCopies project={project} />
      {can('projects.delete', place) && <Delete project={project} />}
    </>
  )
}

function Rename({ project }: { project: Project }) {
  const refresh = useRefresh()
  const save = api.useMutation('patch', '/projects/{id}', {
    onSuccess: async (answer) => {
      offerUndo('The project was renamed.', answer)
      await refresh()
    },
  })
  return (
    <NameForm
      key={project.name}
      name={project.name}
      action="Save"
      pending={save.isPending}
      error={save.error}
      send={(name) => save.mutate({ params: { path: { id: project.id } }, body: { name } })}
    />
  )
}

type NameFormProps = {
  name?: string
  action: string
  pending: boolean
  error: unknown
  send: (name: string) => void
  children?: ReactNode
}

function NameForm(props: NameFormProps) {
  return (
    <form
      className="flex max-w-sm flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        props.send(String(new FormData(event.currentTarget).get('name')))
      }}
    >
      <Field
        ref={props.children ? focus : undefined}
        label="Name"
        name="name"
        required
        defaultValue={props.name}
        error={props.error}
      />
      <Problem error={props.error} fields={['name']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={props.pending}>
          {props.action}
        </Button>
        {props.children}
      </div>
    </form>
  )
}

function Environments({ project }: { project: Project }) {
  const environments = useEnvironments(project.id)
  const refresh = useRefresh()
  const can = useCan()
  const [adding, setAdding] = useState(false)
  const create = api.useMutation('post', '/environments', {
    onSuccess: async (answer) => {
      offerUndo('The environment was created.', answer)
      await refresh()
      setAdding(false)
    },
  })
  const mayAdd = can('environments.create', { team_id: project.team_id, project_id: project.id })
  return (
    <section aria-labelledby="environments" className="flex flex-col gap-3">
      <div className="flex min-h-9 items-center justify-between gap-4">
        <h2 id="environments" className="font-medium">
          Environments
        </h2>
        {mayAdd && !adding && (
          <Button look="plain" onClick={() => setAdding(true)}>
            New environment
          </Button>
        )}
      </div>
      {adding && (
        <NameForm
          action="Create environment"
          pending={create.isPending}
          error={create.error}
          send={(name) => create.mutate({ body: { project_id: project.id, name } })}
        >
          <Button
            look="plain"
            onClick={() => {
              create.reset()
              setAdding(false)
            }}
          >
            Cancel
          </Button>
        </NameForm>
      )}
      <Load query={environments}>
        {(items) => (
          <ul className="divide-y divide-line rounded-md border border-line bg-panel">
            {items.map((environment) => (
              <li key={environment.id} className="px-4 py-3">
                <Row environment={environment} team_id={project.team_id} />
              </li>
            ))}
          </ul>
        )}
      </Load>
    </section>
  )
}

function Row({ environment, team_id }: { environment: Environment; team_id: string }) {
  const [open, setOpen] = useState<'rename' | 'copy' | 'delete'>()
  const refresh = useRefresh()
  const can = useCan()
  const { id, name } = environment
  const place = { team_id, project_id: environment.project_id, environment_id: id }
  const mayCopy =
    environment.kind !== 'preview' &&
    can('environments.create', { team_id, project_id: environment.project_id })
  const done = (text: string) => async (answer: unknown) => {
    offerUndo(text, answer)
    await refresh()
    setOpen(undefined)
  }
  const rename = api.useMutation('patch', '/environments/{id}', {
    onSuccess: done('The environment was renamed.'),
  })
  const remove = api.useMutation('delete', '/environments/{id}', {
    onSuccess: done(`${name} was deleted.`),
  })
  const params = { path: { id } }
  const close = () => {
    rename.reset()
    remove.reset()
    setOpen(undefined)
  }

  if (open === 'rename') {
    return (
      <NameForm
        name={name}
        action="Save"
        pending={rename.isPending}
        error={rename.error}
        send={(next) => rename.mutate({ params, body: { name: next } })}
      >
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </NameForm>
    )
  }
  if (open === 'copy') return <CopyEnvironment environment={environment} close={close} />
  return (
    <div className="flex flex-wrap items-center gap-2">
      <span className="mr-auto break-words">{name}</span>
      {can('environments.update', place) && (
        <Button look="plain" aria-label={`Rename ${name}`} onClick={() => setOpen('rename')}>
          Rename
        </Button>
      )}
      {mayCopy && (
        <Button look="plain" aria-label={`Copy ${name}`} onClick={() => setOpen('copy')}>
          Copy
        </Button>
      )}
      {environment.kind !== 'production' && can('environments.delete', place) && (
        <Button look="plain" aria-label={`Delete ${name}`} onClick={() => setOpen('delete')}>
          Delete
        </Button>
      )}
      {open === 'delete' && (
        <Confirm
          title={`Delete the environment ${name}?`}
          action="Delete environment"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p>Everything in it stops. You can bring it back for 7 days.</p>
        </Confirm>
      )}
    </div>
  )
}

function Delete({ project }: { project: Project }) {
  const [open, setOpen] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/projects/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${project.name} was deleted.`, answer)
      // First away from here, because this page is gone when it is read again.
      await navigate({ to: '/projects' })
      await refresh()
    },
  })
  return (
    <section aria-labelledby="delete" className="flex flex-col items-start gap-3">
      <h2 id="delete" className="font-medium">
        Delete this project
      </h2>
      <p className="text-muted">All its apps and databases stop.</p>
      <Button look="plain" onClick={() => setOpen(true)}>
        Delete project
      </Button>
      {open && (
        <Confirm
          title={`Delete the project ${project.name}?`}
          action="Delete project"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id: project.id } } })}
          close={() => {
            remove.reset()
            setOpen(false)
          }}
        >
          <p>All its apps and databases stop. You can bring it back for 7 days.</p>
        </Confirm>
      )}
    </section>
  )
}
