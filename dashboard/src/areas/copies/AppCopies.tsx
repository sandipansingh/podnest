import { useNavigate } from '@tanstack/react-router'
import { Copy as CopyIcon, FolderInput } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { client } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'
import { CopyForm } from './CopyForm'
import { useLookFirst, usePlaces } from './data'
import { Warnings } from './Warnings'

type Props = { app: Service; project: Project }

const TO_CREATE = ['services.create', 'env_vars.create']
const TO_MOVE = ['services.update', 'env_vars.update', 'services.delete']

/** Copying and moving an app, on its settings. */
export function AppCopies({ app, project }: Props) {
  const can = useCan()
  const places = usePlaces(project, TO_CREATE)
  const here = {
    team_id: project.team_id,
    project_id: project.id,
    environment_id: app.environment_id,
  }
  const others = places.filter((place) => place.id !== app.environment_id)
  const mayMove = others.length > 0 && TO_MOVE.every((permission) => can(permission, here))
  if (places.length === 0 && !mayMove) return null
  return (
    <Section title={mayMove ? 'Copy and move' : 'Copy'}>
      <List>
        {places.length > 0 && <Copy app={app} places={places} teamId={project.team_id} />}
        {mayMove && <Move app={app} places={others} />}
      </List>
    </Section>
  )
}

type Places = ReturnType<typeof usePlaces>

function useOpenApp(places: Places) {
  const navigate = useNavigate()
  const refresh = useRefresh()
  return async (id: string, environment_id: string) => {
    const place = places.find((one) => one.id === environment_id)
    if (place) await navigate({ to: `/projects/${place.project_id}/apps/${id}` })
    await refresh()
  }
}

type CopyProps = { app: Service; places: Places; teamId: string }

function Copy({ app, places, teamId }: CopyProps) {
  const [open, setOpen] = useState(false)
  const openApp = useOpenApp(places)
  return (
    <Row
      title="Copy this app"
      about="A new app with the same settings and env vars. It gets its own address."
    >
      <Button look="plain" onClick={() => setOpen(true)}>
        <CopyIcon size={16} />
        Copy app
      </Button>
      {open && (
        <CopyForm
          kind="app"
          name={app.name}
          places={places}
          place={app.environment_id}
          server={{ teamId, first: app.server_id }}
          send={(body, query) =>
            client.POST('/services/{id}/duplicate', {
              params: { path: { id: app.id }, query },
              body,
            })
          }
          done={async (id, body) => {
            setOpen(false)
            await openApp(id, body.environment_id ?? app.environment_id)
          }}
          close={() => setOpen(false)}
        />
      )}
    </Row>
  )
}

function Move({ app, places }: { app: Service; places: Places }) {
  const [open, setOpen] = useState(false)
  const openApp = useOpenApp(places)
  const move = useLookFirst({
    send: (environment_id: string, query) =>
      client.POST('/services/{id}/change-environment', {
        params: { path: { id: app.id }, query },
        body: { environment_id },
      }),
    text: () => `${app.name} was moved.`,
    done: async (_, environment_id) => {
      setOpen(false)
      await openApp(app.id, environment_id)
    },
  })
  const nameOf = (id: string) => places.find((place) => place.id === id)?.label ?? id
  return (
    <Row
      title="Move this app"
      about="To another environment or project, with its domains, env vars and deploys."
    >
      <Button look="plain" onClick={() => setOpen(true)}>
        <FolderInput size={16} />
        Move app
      </Button>
      {open && (
        <FormWindow
          title={`Move ${app.name}`}
          action="Move app"
          pending={move.looking}
          error={move.problem}
          fields={['environment_id']}
          send={(form) => move.look(String(form.get('environment_id')))}
          close={() => setOpen(false)}
        >
          <Select ref={focus} label="Move to" name="environment_id" error={move.problem}>
            {places.map(({ id, label }) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </Select>
        </FormWindow>
      )}
      {move.seen && (
        <Confirm
          title={`Move ${app.name} to ${nameOf(move.seen.body)}?`}
          action="Move it"
          pending={move.changing}
          error={move.changeProblem}
          onConfirm={move.confirm}
          close={move.close}
        >
          <Warnings answer={move.seen.answer} />
        </Confirm>
      )}
    </Row>
  )
}
