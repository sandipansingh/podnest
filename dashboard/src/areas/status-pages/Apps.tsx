import { ChevronUp, Pencil, Plus, X } from 'lucide-react'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Service, StatusApp, StatusPage } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { List, Row } from '../../ui/Table'
import { useProjects, useRefresh, useServices } from '../projects/data'
import { FormWindow, IconButton } from '../teams/parts'

/** The apps of a page, under the names that visitors read. */
export function Apps({ page, mayChange }: { page: StatusPage; mayChange: boolean }) {
  const services = useServices()
  const projects = useProjects()
  const refresh = useRefresh()
  const [open, setOpen] = useState<'new' | StatusApp>()
  const change = api.useMutation('patch', '/status-pages/{id}', {
    onSuccess: async (answer) => {
      offerUndo('The apps of the page were changed.', answer)
      await refresh()
      setOpen(undefined)
    },
  })
  const projectsById = new Map(projects.data?.map((project) => [project.id, project]))
  const found = (id: string) => services.data?.find((service) => service.id === id)
  const place = (service: Service) =>
    `${projectsById.get(service.project_id)?.name ?? 'Project'} / ${service.name}`
  // One in the bin cannot be saved again, and visitors do not see it.
  const save = (apps: StatusApp[]) =>
    change.mutate({
      params: { path: { id: page.id } },
      body: { apps: apps.filter((app) => found(app.service_id)) },
    })
  const left = (services.data ?? []).filter(
    (service) =>
      service.kind !== 'database' &&
      projectsById.get(service.project_id)?.team_id === page.team_id &&
      !page.apps.some((app) => app.service_id === service.id),
  )
  const close = () => {
    change.reset()
    setOpen(undefined)
  }
  const renaming = typeof open === 'object' ? open : undefined
  return (
    <Section
      title="Apps"
      about="Visitors see only these, under the names you give them."
      actions={
        mayChange && (
          <div className="flex flex-wrap items-center gap-3">
            {services.data && projects.data && left.length === 0 && (
              <p className="text-[13px] text-muted">
                {page.apps.length > 0
                  ? 'All your apps are on the page.'
                  : 'Your team has no app yet.'}
              </p>
            )}
            <Button
              look="plain"
              disabled={!services.data || !projects.data || left.length === 0}
              onClick={() => setOpen('new')}
            >
              <Plus size={16} />
              Add an app
            </Button>
          </div>
        )
      }
    >
      <Load query={services}>
        {() =>
          page.apps.length === 0 ? (
            <p className="rounded-lg border border-line bg-panel px-5 py-4 text-muted">
              No app is chosen yet, so the page is empty.
            </p>
          ) : (
            <List label="Apps of the page">
              {page.apps.map((app, at) => {
                const service = found(app.service_id)
                return (
                  <Row
                    key={app.service_id}
                    title={app.name}
                    about={
                      service ? place(service) : 'This app is deleted, so visitors do not see it.'
                    }
                  >
                    {mayChange && (
                      <>
                        {at > 0 && (
                          <IconButton
                            icon={ChevronUp}
                            label={`Move ${app.name} up`}
                            disabled={change.isPending}
                            onClick={() =>
                              save(page.apps.with(at, page.apps[at - 1]!).with(at - 1, app))
                            }
                          />
                        )}
                        {service && (
                          <IconButton
                            icon={Pencil}
                            label={`Rename ${app.name}`}
                            onClick={() => setOpen(app)}
                          />
                        )}
                        <IconButton
                          icon={X}
                          look="danger-soft"
                          label={`Take ${app.name} off the page`}
                          disabled={change.isPending}
                          onClick={() => save(page.apps.filter((other) => other !== app))}
                        />
                      </>
                    )}
                  </Row>
                )
              })}
            </List>
          )
        }
      </Load>
      {!open && <Problem error={change.error} />}
      {open === 'new' && (
        <NewApp
          services={left}
          place={place}
          pending={change.isPending}
          error={change.error}
          send={(app) => save([...page.apps, app])}
          close={close}
        />
      )}
      {renaming && (
        <FormWindow
          title={`Rename ${renaming.name}`}
          action="Save name"
          pending={change.isPending}
          error={change.error}
          fields={['name']}
          close={close}
          send={(form) =>
            save(
              page.apps.map((app) =>
                app.service_id === renaming.service_id
                  ? { ...app, name: String(form.get('name')) }
                  : app,
              ),
            )
          }
        >
          <Field
            ref={focus}
            label="Name for visitors"
            name="name"
            required
            maxLength={200}
            defaultValue={renaming.name}
            error={change.error}
          />
        </FormWindow>
      )}
    </Section>
  )
}

type NewAppProps = {
  services: Service[]
  place: (service: Service) => string
  pending: boolean
  error: unknown
  send: (app: StatusApp) => void
  close: () => void
}

function NewApp({ services, place, send, ...props }: NewAppProps) {
  return (
    <FormWindow
      {...props}
      title="Add an app"
      action="Add app"
      fields={['name']}
      send={(form) =>
        send({ service_id: String(form.get('service')), name: String(form.get('name')) })
      }
    >
      <Select
        ref={focus}
        label="App"
        name="service"
        hint="Podnest measures what visitors can open. Everything else says “Not measured”."
      >
        {services.map((service) => (
          <option key={service.id} value={service.id}>
            {place(service)}
          </option>
        ))}
      </Select>
      <Field
        label="Name for visitors"
        name="name"
        required
        maxLength={200}
        placeholder="Website"
        hint="Everyone can read it. The real name of the app is not shown."
        error={props.error}
      />
    </FormWindow>
  )
}
