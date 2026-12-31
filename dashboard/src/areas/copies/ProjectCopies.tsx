import { useMutation } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { client } from '../../api/client'
import type { Environment, Project } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { useRefresh } from '../projects/data'
import { Section } from '../teams/parts'
import { CopyForm } from './CopyForm'
import { fileName } from './plan'

/** Copying and exporting a project, on its settings. */
export function ProjectCopies({ project }: { project: Project }) {
  const can = useCan()
  return (
    <>
      {can('projects.create', { team_id: project.team_id }) && <CopyProject project={project} />}
      <Export project={project} />
    </>
  )
}

function CopyProject({ project }: { project: Project }) {
  const [open, setOpen] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefresh()
  return (
    <Section title="Copy this project">
      <p className="text-muted">
        A new project with the same environments, apps, databases and env vars. Data and domains
        stay here.
      </p>
      {open ? (
        <CopyForm
          kind="project"
          name={project.name}
          send={(body, query) =>
            client.POST('/projects/{id}/duplicate', {
              params: { path: { id: project.id }, query },
              body,
            })
          }
          done={async (id) => {
            await navigate({ to: `/projects/${id}` })
            await refresh()
          }}
          close={() => setOpen(false)}
        />
      ) : (
        <Button look="plain" className="self-start" onClick={() => setOpen(true)}>
          Copy project
        </Button>
      )}
    </Section>
  )
}

/** The form for one environment, in the list of the project's settings. */
export function CopyEnvironment(props: { environment: Environment; close: () => void }) {
  const { id, name } = props.environment
  const refresh = useRefresh()
  return (
    <CopyForm
      kind="environment"
      name={name}
      send={(body, query) =>
        client.POST('/environments/{id}/duplicate', { params: { path: { id }, query }, body })
      }
      done={async () => {
        await refresh()
        props.close()
      }}
      close={props.close}
    />
  )
}

function Export({ project }: { project: Project }) {
  const load = useMutation({
    // Not kept, because env vars are in it.
    gcTime: 0,
    mutationFn: async () => {
      const params = { path: { id: project.id } }
      const { data } = await client.GET('/projects/{id}/export', { params })
      save(fileName(project.name), JSON.stringify(data, null, 2))
    },
  })
  return (
    <Section title="Export this project">
      <p className="text-muted">
        A file to import on another Podnest. The values of secret env vars are not in it, and
        neither are data and domains.
      </p>
      <Problem error={load.error} />
      <Button
        look="plain"
        className="self-start"
        disabled={load.isPending}
        onClick={() => load.mutate()}
      >
        Download file
      </Button>
    </Section>
  )
}

function save(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: 'application/json' }))
  const link = document.createElement('a')
  link.href = url
  link.download = name
  link.click()
  // Safari still reads it for a moment.
  setTimeout(() => URL.revokeObjectURL(url), 10_000)
}
