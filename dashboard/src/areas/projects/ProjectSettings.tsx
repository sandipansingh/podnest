import { useNavigate, useSearch } from '@tanstack/react-router'
import { GitBranch, Globe, Plus } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Environment, Project, Service } from '../../api/schema'
import { Button, Field, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { type Column, Table } from '../../ui/Table'
import { Window } from '../../ui/Window'
import { CopyEnvironment, ProjectCopies } from '../copies/ProjectCopies'
import { VisitorAccess } from '../site-rules/VisitorAccess'
import { MoveToTeam } from '../team-moves/MoveToTeam'
import { useEnvironments, useRefresh, useServices } from './data'
import { DeletePart } from './parts'
import { countOf } from './words'
import { BaseDomains } from '../domains/BaseDomains'

export default function ProjectSettings({ project }: { project: Project }) {
  const can = useCan()
  const place = { team_id: project.team_id, project_id: project.id }
  return (
    <>
      {can('projects.update', place) && <Rename project={project} />}
      <Environments project={project} />
      <BaseDomains project={project} />
      <VisitorAccess project={project} />
      <ProjectCopies project={project} />
      {can('projects.delete', place) && (
        <>
          <MoveToTeam project={project} />
          <Delete project={project} />
        </>
      )}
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
    <Section title="General">
      <Panel>
        <form
          key={project.name}
          className="flex max-w-lg flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            const name = nameIn(event.currentTarget)
            save.mutate({ params: { path: { id: project.id } }, body: { name } })
          }}
        >
          <Field
            label="Name"
            name="name"
            required
            defaultValue={project.name}
            hint="The addresses of its apps stay the same."
            error={save.error}
          />
          <Problem error={save.error} fields={['name']} />
          <Button look="plain" type="submit" className="self-start" disabled={save.isPending}>
            Save
          </Button>
        </form>
      </Panel>
    </Section>
  )
}

/** `services` come a moment later. */
const inIt = (services: Service[] | undefined, id: string) =>
  services && countOf(services.filter((one) => one.environment_id === id))

const columnsOf = (services: Service[] | undefined): Column<Environment>[] => [
  {
    title: 'Name',
    cell: ({ id, name, kind }) => (
      <span className="flex items-center gap-3">
        {kind === 'production' ? (
          <Globe size={16} className="shrink-0 text-muted" />
        ) : (
          <GitBranch size={16} className="shrink-0 text-muted" />
        )}
        <span className="min-w-0">
          {name}
          <span className="block font-normal text-muted md:hidden">{inIt(services, id)}</span>
        </span>
      </span>
    ),
  },
  {
    title: 'What is in it',
    wideOnly: true,
    cell: ({ id }) => <span className="text-muted">{inIt(services, id)}</span>,
  },
]

function Environments({ project }: { project: Project }) {
  const environments = useEnvironments(project.id)
  const refresh = useRefresh()
  const can = useCan()
  const services = useServices(project.id)
  const navigate = useNavigate()
  // The project page has a link that opens the window right away.
  const linked = (useSearch({ strict: false }) as { new?: string }).new === 'environment'
  const [clicked, setOpen] = useState<Open>()
  const open: Open | undefined = clicked ?? (linked ? { what: 'create' } : undefined)
  const close = () => {
    setOpen(undefined)
    if (linked) void navigate({ to: '.', search: {}, replace: true })
  }
  const done = (text: string) => async (answer: unknown) => {
    offerUndo(text, answer)
    await refresh()
    close()
  }
  const place = { team_id: project.team_id, project_id: project.id }
  const may = (permission: string, { id }: Environment) =>
    can(permission, { ...place, environment_id: id })
  const mayAdd = can('environments.create', place)
  const buttons = (environment: Environment) => (
    <>
      {may('environments.update', environment) && (
        <Button
          look="plain"
          aria-label={`Rename ${environment.name}`}
          onClick={() => setOpen({ what: 'rename', environment })}
        >
          Rename
        </Button>
      )}
      {environment.kind !== 'preview' && mayAdd && (
        <Button
          look="plain"
          aria-label={`Copy ${environment.name}`}
          onClick={() => setOpen({ what: 'copy', environment })}
        >
          Copy
        </Button>
      )}
      {environment.kind !== 'production' && may('environments.delete', environment) && (
        <Button
          look="danger-soft"
          aria-label={`Delete ${environment.name}`}
          onClick={() => setOpen({ what: 'delete', environment })}
        >
          Delete
        </Button>
      )}
    </>
  )
  return (
    <Section
      title="Environments"
      about="Each has its own apps, databases and env vars."
      actions={
        mayAdd && (
          <Button look="plain" onClick={() => setOpen({ what: 'create' })}>
            <Plus size={16} />
            New environment
          </Button>
        )
      }
    >
      <Load query={environments}>
        {(items) => (
          <Table
            label="Environments"
            rows={items}
            id={({ id }) => id}
            empty="This project has no environments."
            columns={columnsOf(services.data)}
            actions={buttons}
          />
        )}
      </Load>
      {open?.what === 'create' && mayAdd && (
        <NewEnvironment
          project={project}
          done={done('The environment was created.')}
          close={close}
        />
      )}
      {open?.what === 'rename' && (
        <RenameEnvironment
          environment={open.environment}
          done={done('The environment was renamed.')}
          close={close}
        />
      )}
      {open?.what === 'copy' && <CopyEnvironment environment={open.environment} close={close} />}
      {open?.what === 'delete' && (
        <DeleteEnvironment
          environment={open.environment}
          done={done(`${open.environment.name} was deleted.`)}
          close={close}
        />
      )}
    </Section>
  )
}

type Open = { what: 'create' } | { what: 'rename' | 'copy' | 'delete'; environment: Environment }
type Shared = { done: (answer: unknown) => Promise<void>; close: () => void }

function NewEnvironment({ project, done, close }: Shared & { project: Project }) {
  const create = api.useMutation('post', '/environments', { onSuccess: done })
  return (
    <NameWindow
      title="New environment"
      placeholder="staging"
      action="Create environment"
      pending={create.isPending}
      error={create.error}
      send={(name) => create.mutate({ body: { project_id: project.id, name } })}
      close={close}
    />
  )
}

function RenameEnvironment({ environment, done, close }: Shared & { environment: Environment }) {
  const rename = api.useMutation('patch', '/environments/{id}', { onSuccess: done })
  const params = { path: { id: environment.id } }
  return (
    <NameWindow
      title={`Rename ${environment.name}`}
      name={environment.name}
      action="Save"
      pending={rename.isPending}
      error={rename.error}
      send={(name) => rename.mutate({ params, body: { name } })}
      close={close}
    />
  )
}

function DeleteEnvironment({ environment, done, close }: Shared & { environment: Environment }) {
  const remove = api.useMutation('delete', '/environments/{id}', { onSuccess: done })
  return (
    <Confirm
      look="danger"
      title={`Delete the environment ${environment.name}?`}
      action="Delete environment"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: environment.id } } })}
      close={close}
    >
      <p>Everything in it stops. You can bring it back for 7 days.</p>
    </Confirm>
  )
}

type NameWindowProps = {
  title: string
  name?: string
  placeholder?: string
  action: string
  pending: boolean
  error: unknown
  send: (name: string) => void
  close: () => void
}

function NameWindow(props: NameWindowProps) {
  return (
    <Window title={props.title} close={props.close}>
      <form
        className="flex flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          props.send(nameIn(event.currentTarget))
        }}
      >
        <Field
          ref={focus}
          label="Name"
          name="name"
          required
          placeholder={props.placeholder}
          defaultValue={props.name}
          error={props.error}
        />
        <Problem error={props.error} fields={['name']} />
        <div className="flex justify-end gap-2">
          <Button look="quiet" onClick={props.close}>
            Cancel
          </Button>
          <Button type="submit" disabled={props.pending}>
            {props.action}
          </Button>
        </div>
      </form>
    </Window>
  )
}

const nameIn = (form: HTMLFormElement) => String(new FormData(form).get('name'))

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
    <>
      <DeletePart
        title="Delete this project"
        what="All its apps and databases stop."
        action="Delete project"
        onClick={() => setOpen(true)}
      />
      {open && (
        <Confirm
          look="danger"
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
    </>
  )
}
