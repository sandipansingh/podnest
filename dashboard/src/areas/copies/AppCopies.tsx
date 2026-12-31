import { useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { client } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { Section } from '../teams/parts'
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
  return (
    <>
      {places.length > 0 && <Copy app={app} places={places} />}
      {others.length > 0 && TO_MOVE.every((permission) => can(permission, here)) && (
        <Move app={app} places={others} />
      )}
    </>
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

function Copy({ app, places }: { app: Service; places: Places }) {
  const [open, setOpen] = useState(false)
  const openApp = useOpenApp(places)
  return (
    <Section title="Copy this app">
      <p className="text-muted">
        A new app with the same settings and env vars. It gets its own address.
      </p>
      {open ? (
        <CopyForm
          kind="app"
          name={app.name}
          places={places}
          place={app.environment_id}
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
      ) : (
        <Button look="plain" className="self-start" onClick={() => setOpen(true)}>
          Copy app
        </Button>
      )}
    </Section>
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
    <Section title="Move this app">
      <p className="text-muted">
        To another environment or project, with its domains, env vars and deploys.
      </p>
      {open ? (
        <form
          aria-label={`Move ${app.name}`}
          className="flex max-w-sm flex-col gap-4"
          onSubmit={(event) => {
            event.preventDefault()
            move.look(String(new FormData(event.currentTarget).get('environment_id')))
          }}
        >
          <Select ref={focus} label="Move to" name="environment_id" error={move.problem}>
            {places.map(({ id, label }) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </Select>
          <Problem error={move.problem} fields={['environment_id']} />
          <div className="flex gap-2">
            <Button type="submit" disabled={move.looking}>
              Move app
            </Button>
            <Button look="plain" onClick={() => setOpen(false)}>
              Cancel
            </Button>
          </div>
        </form>
      ) : (
        <Button look="plain" className="self-start" onClick={() => setOpen(true)}>
          Move app
        </Button>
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
    </Section>
  )
}
