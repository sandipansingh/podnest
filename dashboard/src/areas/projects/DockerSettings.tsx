import { useState } from 'react'
import { useCan } from '../../api/access'
import { client } from '../../api/client'
import type { AppSettings, EditService, Project, Service } from '../../api/schema'
import { Button, Field, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Check, TextArea } from '../../ui/fields'
import { useAskFirst } from './AskFirst'
import { useRefresh } from './data'
import { linesOf, type Options, optionsOf } from './docker-options'
import { formOf } from './settings'

const FIELDS = [
  'user',
  'working_dir',
  'stop_signal',
  'stop_seconds',
  'shm_mb',
  'tmpfs',
  'ulimits',
  'sysctls',
  'hosts',
  'keep_rights',
]

/** Options of the container, for people who know Docker. Closed until somebody needs them. */
export function DockerSettings({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const saved: Options = (app.settings as Partial<AppSettings>).docker ?? {}
  const used = Object.keys(saved).length > 0
  const [open, setOpen] = useState(used)
  return (
    <Section
      title="Docker options"
      about="For apps that need something special. Most apps need none of this."
      actions={
        !open && (
          <Button look="plain" onClick={() => setOpen(true)}>
            Show options
          </Button>
        )
      }
    >
      {open && (
        <Panel>
          <Form
            key={JSON.stringify(saved)}
            app={app}
            saved={saved}
            mayEdit={can('services.update', { ...app, team_id: project.team_id })}
          />
        </Panel>
      )}
    </Section>
  )
}

type FormProps = { app: Service; saved: Options; mayEdit: boolean }

function Form({ app, saved, mayEdit }: FormProps) {
  const refresh = useRefresh()
  const [wrong, setWrong] = useState<unknown>()
  const [drops, setDrops] = useState(saved.drop_rights ?? false)
  const lines = linesOf(saved)
  const { ask, pending, error, question } = useAskFirst({
    title: 'Save the Docker options?',
    action: 'Save Docker options',
    send: async (docker: Options, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      // Only what is named here changes, the other settings stay.
      const body = { settings: { docker } as unknown as EditService['settings'] }
      return (await client.PATCH('/services/{id}', { params, body })).data
    },
    done: async (answer) => {
      offerUndo('Saved. The next deploy uses it.', answer)
      await refresh()
    },
  })
  const problem = wrong ?? error
  return (
    <>
      <form
        onSubmit={(event) => {
          event.preventDefault()
          setWrong(undefined)
          try {
            ask(optionsOf(formOf(event.currentTarget)))
          } catch (cannotRead) {
            setWrong(cannotRead)
          }
        }}
      >
        <fieldset disabled={!mayEdit} className="@container flex min-w-0 flex-col gap-6">
          <div className="grid items-start gap-x-8 gap-y-5 @xl:grid-cols-2">
            <Field
              label="User"
              name="user"
              autoCapitalize="none"
              defaultValue={saved.user ?? ''}
              hint="Who the app runs as, such as 1000 or node:node. Empty means the one of the image."
              error={problem}
            />
            <Field
              label="Working folder"
              name="working_dir"
              autoCapitalize="none"
              defaultValue={saved.working_dir ?? ''}
              hint="The whole path, such as /app. Empty means the one of the image."
              error={problem}
            />
            <Field
              label="Stop signal"
              name="stop_signal"
              autoCapitalize="characters"
              defaultValue={saved.stop_signal ?? ''}
              hint="Such as SIGINT. Empty means the one of the image."
              error={problem}
            />
            <Field
              label="Seconds to stop"
              name="stop_seconds"
              type="number"
              min={1}
              max={3600}
              defaultValue={saved.stop_seconds ?? ''}
              hint="How long the app has to end well. Empty means 10. Only an old version gets more than 60, while the new one runs already."
              error={problem}
            />
            <Field
              label="Shared memory in MB"
              name="shm_mb"
              type="number"
              min={1}
              defaultValue={saved.shm_mb ?? ''}
              hint="The size of /dev/shm, such as for a browser. It counts as memory of the app. Empty means 64."
              error={problem}
            />
            <TextArea
              label="Folders in memory"
              name="tmpfs"
              rows={2}
              defaultValue={lines.tmpfs}
              placeholder="/tmp 64"
              hint="On each line a folder and its size in MB. They are empty at each start."
              error={problem}
            />
            <TextArea
              label="Limits"
              name="ulimits"
              rows={2}
              defaultValue={lines.ulimits}
              placeholder="nofile 1024 4096"
              hint="On each line nofile, nproc, core, memlock or stack, then the soft and the hard limit. -1 is no limit."
              error={problem}
            />
            <TextArea
              label="Network settings"
              name="sysctls"
              rows={2}
              defaultValue={lines.sysctls}
              placeholder="net.core.somaxconn=1024"
              hint="Settings of the kernel for this app only. They start with net."
              error={problem}
            />
            <TextArea
              label="More host names"
              name="hosts"
              rows={2}
              defaultValue={lines.hosts}
              placeholder="old.example.com 10.1.2.3"
              hint="On each line a name and its IP address."
              error={problem}
            />
          </div>
          <div className="flex flex-col gap-4">
            <Check
              name="init"
              label="Clean up after processes that the app leaves behind"
              defaultChecked={saved.init ?? false}
            />
            <Check
              name="read_only"
              label="The app cannot change its files"
              defaultChecked={saved.read_only ?? false}
              hint="It can only write in its volumes and in the folders in memory."
            />
            <Check
              name="drop_rights"
              label="Take all special rights of Linux away"
              checked={drops}
              onChange={(event) => setDrops(event.target.checked)}
              hint="Safer, but some programs do not start without them."
            />
            {drops && (
              <TextArea
                label="Rights to keep"
                name="keep_rights"
                rows={2}
                defaultValue={lines.keep_rights}
                placeholder="NET_BIND_SERVICE"
                error={problem}
              />
            )}
          </div>
          <Problem error={problem} fields={FIELDS} />
          {mayEdit && (
            <Button type="submit" look="plain" className="self-start" disabled={pending}>
              Save Docker options
            </Button>
          )}
        </fieldset>
      </form>
      {question}
    </>
  )
}
