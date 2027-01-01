import { useNavigate } from '@tanstack/react-router'
import { Copy, Download } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { client } from '../../api/client'
import type { Environment, Project } from '../../api/schema'
import { Button } from '../../ui'
import { Section } from '../../ui/Card'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { CopyForm } from './CopyForm'
import { ExportForm } from './ExportForm'

/** Copying and exporting a project, on its settings. */
export function ProjectCopies({ project }: { project: Project }) {
  const can = useCan()
  const mayCopy = can('projects.create', { team_id: project.team_id })
  // Not with a role for only one environment, because a file holds the whole project.
  const mayExport = can('projects.read', { team_id: project.team_id, project_id: project.id })
  if (!mayCopy && !mayExport) return null
  return (
    <Section title={mayCopy ? 'Copy and export' : 'Export'}>
      <List>
        {mayCopy && <CopyProject project={project} />}
        {mayExport && <Export project={project} />}
      </List>
    </Section>
  )
}

function CopyProject({ project }: { project: Project }) {
  const [open, setOpen] = useState(false)
  const navigate = useNavigate()
  const refresh = useRefresh()
  return (
    <Row
      title="Copy this project"
      about="A new project with the same environments, apps, databases and env vars. Data and domains stay here."
    >
      <Button look="plain" onClick={() => setOpen(true)}>
        <Copy size={16} />
        Copy project
      </Button>
      {open && (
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
      )}
    </Row>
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
  const [open, setOpen] = useState(false)
  return (
    <Row
      title="Export this project"
      about="For another Podnest, or as Docker Compose files that run without Podnest."
    >
      <Button look="plain" onClick={() => setOpen(true)}>
        <Download size={16} />
        Export project
      </Button>
      {open && <ExportForm project={project} close={() => setOpen(false)} />}
    </Row>
  )
}
