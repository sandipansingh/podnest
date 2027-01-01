import { CircleAlert, Clock, Database, EyeOff, type LucideIcon } from 'lucide-react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { PageCheck as Check, EditPageCheck, Project, Service } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { TextArea } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { linesOf } from '../site-rules/rules'

type Props = { app: Service; project: Project }

/** Opens the most visited pages before a new version goes live. */
export default function PageCheck({ app, project }: Props) {
  const query = api.useQuery('get', '/services/{id}/visited-pages', {
    params: { path: { id: app.id } },
  })
  return (
    <Load query={query}>
      {(check) => (
        <div className="grid grid-cols-1 items-start gap-6 lg:grid-cols-2">
          <div className="flex min-w-0 flex-col gap-6">
            {/* A new value from the server, for example after an undo, starts the form again. */}
            <Choice key={check.skip.join('\n')} app={app} project={project} check={check} />
            {check.pages && <Pages check={check} pages={check.pages} />}
          </div>
          <Facts />
        </div>
      )}
    </Load>
  )
}

function Choice({ app, project, check }: Props & { check: Check }) {
  const refresh = useRefresh()
  const mayChange = useCan()('services.update', {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  })
  const { ask, pending, error, question } = useAskFirst({
    title: `Open the pages of ${app.name} before each new version?`,
    action: 'Switch on',
    send: async (body: EditPageCheck, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/visited-pages', { params, body })).data
    },
    done: async (answer) => {
      offerUndo(`The page check of ${app.name} was changed.`, answer)
      await refresh()
    },
  })
  return (
    <section
      aria-labelledby="page-check-title"
      className="flex flex-col items-start gap-4 rounded-lg border border-line bg-raised p-5 shadow-card"
    >
      <div className="flex w-full flex-wrap items-center justify-between gap-2">
        <h2 id="page-check-title" className="text-base font-semibold">
          Open the most visited pages first
        </h2>
        <State check={check} />
      </div>
      <p className="text-muted">
        Before a new version goes live, Podnest opens up to 20 of your most visited pages in it. If
        one works in the live version and is gone or fails in the new one, the live version stays.
      </p>
      {check.cannot && <p>{check.cannot}</p>}
      {check.on && !check.request_logs && (
        <p>
          The request log of this app is off, so Podnest does not know which pages people visit.
          Switch it on under Visitors.
        </p>
      )}
      <form
        className="flex w-full flex-col items-start gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const skip = linesOf(String(new FormData(event.currentTarget).get('skip') ?? ''))
          ask({ on: check.on, skip })
        }}
      >
        <fieldset disabled={!mayChange} className="w-full min-w-0">
          <TextArea
            label="Never open these pages"
            hint="One on each line, such as /account. Everything below it is left out too."
            name="skip"
            defaultValue={check.skip.join('\n')}
            placeholder="/account"
            error={error}
          />
        </fieldset>
        <Problem error={error} fields={['skip']} />
        {mayChange && (
          <div className="flex flex-wrap gap-2">
            {(check.on || !check.cannot) && (
              <Button
                look={check.on ? 'warn-soft' : 'go'}
                disabled={pending}
                onClick={(event) => {
                  const form = new FormData(event.currentTarget.form ?? undefined)
                  ask({ on: !check.on, skip: linesOf(String(form.get('skip') ?? '')) })
                }}
              >
                Switch {check.on ? 'off' : 'on'}
              </Button>
            )}
            <Button type="submit" disabled={pending}>
              Save pages
            </Button>
          </div>
        )}
      </form>
      {question}
    </section>
  )
}

function State({ check }: { check: Check }) {
  if (!check.on) return <Status look="asleep">Off</Status>
  if (check.cannot || !check.request_logs) return <Status look="asleep">Does nothing</Status>
  return <Status look="live">On</Status>
}

function Pages({ check, pages }: { check: Check; pages: NonNullable<Check['pages']> }) {
  return (
    <section
      aria-labelledby="visited-title"
      className="rounded-lg border border-line bg-panel px-5 py-4"
    >
      <h2 id="visited-title" className="font-medium">
        What the next deploy opens
      </h2>
      {pages.length === 0 ? (
        <p className="text-muted">
          Nothing yet. A page needs {check.least_views} views in the last {check.days} days.
        </p>
      ) : (
        <ul className="mt-2 divide-y divide-line">
          {pages.map(({ path, views }) => (
            <li key={path} className="flex justify-between gap-4 py-2">
              <span className="min-w-0 break-all font-mono">{path}</span>
              <span className="shrink-0 text-muted">{views} views</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}

const facts: [LucideIcon, string, string][] = [
  [
    Database,
    'Both versions use the same data',
    'Opening a page can change something, such as a counter. Name pages that do. Podnest leaves out addresses with words such as logout, delete or unsubscribe by itself.',
  ],
  [
    EyeOff,
    'As a visitor who is not signed in',
    'Podnest sends no cookies, and never what stood after the ? of an address. A page that asks for a login cannot be compared.',
  ],
  [
    CircleAlert,
    'What stops a new version',
    'Status 404, 410, or 500 and above, twice in a row, while the live version still shows the page. A new redirect or login is only a note in the log of the deploy. To let a stopped version go live anyway, deploy it once more.',
  ],
  [
    Clock,
    'It takes up to a minute',
    'Each page has five seconds. A slow page never stops a new version. Nothing is opened at the first deploy, or while the live version does not run.',
  ],
]

function Facts() {
  return (
    <section
      aria-label="Good to know"
      className="divide-y divide-line rounded-lg border border-line bg-panel"
    >
      {facts.map(([Icon, title, text]) => (
        <div key={title} className="flex gap-3 px-5 py-4">
          <Icon size={16} aria-hidden="true" className="mt-0.5 shrink-0 text-muted" />
          <div>
            <h3 className="font-medium">{title}</h3>
            <p className="text-muted">{text}</p>
          </div>
        </div>
      ))}
    </section>
  )
}
