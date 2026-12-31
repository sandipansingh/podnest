import { useMutation } from '@tanstack/react-query'
import { useNavigate, useParams } from '@tanstack/react-router'
import { type SubmitEvent, useRef, useState } from 'react'
import { useCan } from '../../api/access'
import { ApiError, api, client } from '../../api/client'
import type { Service, TeamTemplateContent, ValueFrom } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen, Submit } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, Select, TextArea } from '../../ui/fields'
import { Trail } from '../../ui/Trail'
import { type FileRow, filesOf } from '../compose/form'
import { Card, Files } from '../compose/StackFields'
import { useProjects, useRefresh, useServices } from '../projects/data'
import { useTeamsForTemplates } from './data'
import {
  EMPTY,
  guess,
  namesIn,
  namesInFile,
  type PageRow,
  pageRows,
  variablesOf,
  type Wishes,
  webOf,
  wishesOf,
} from './own'

const LIST = { to: '/templates', title: 'One-click services' }

export function NewOwnTemplate() {
  const teams = useTeamsForTemplates()
  const [chosen, setChosen] = useState<string>()
  const team = teams.find(({ id }) => id === chosen) ?? teams[0]
  return (
    <>
      <Trail steps={[LIST]} />
      <Screen
        title="New template"
        about="Save a Docker Compose file once, and everyone in your team can install it."
      >
        {!team ? (
          <Empty>Your role does not allow templates for a whole team.</Empty>
        ) : (
          <Form
            key={team.id}
            teamId={team.id}
            saved={EMPTY}
            team={
              teams.length > 1 && (
                <Select
                  label="Team"
                  value={team.id}
                  onChange={(event) => setChosen(event.target.value)}
                >
                  {teams.map(({ id, name }) => (
                    <option key={id} value={id}>
                      {name}
                    </option>
                  ))}
                </Select>
              )
            }
          />
        )}
      </Screen>
    </>
  )
}

export function EditOwnTemplate() {
  const { templateId: id = '' } = useParams({ strict: false }) as { templateId?: string }
  const template = api.useQuery('get', '/team-templates/{id}', { params: { path: { id } } })
  const can = useCan()
  return (
    <Load query={template}>
      {(found) => (
        <>
          <Trail steps={[LIST, { to: `/templates/${id}`, title: found.name }]} />
          <Screen
            title={`Edit ${found.name}`}
            about="Services made from it stay as they are until somebody updates them."
          >
            {can('services.update', { team_id: found.team_id }) ? (
              <Form id={id} teamId={found.team_id} saved={found.content} />
            ) : (
              <Empty>Your role does not allow changes of this template.</Empty>
            )}
          </Screen>
        </>
      )}
    </Load>
  )
}

type FormProps = {
  /** Empty for a new one. */
  id?: string
  teamId: string
  saved: TeamTemplateContent
  team?: React.ReactNode
}

/** Errors that have a field of their own here. */
const SHOWN = ['name', 'description', 'compose', 'memory_mb', 'timeout_seconds']
const MORE = ['memory_mb', 'timeout_seconds']

function Form({ id, teamId, saved, team }: FormProps) {
  const [compose, setCompose] = useState(saved.compose)
  const [files, setFiles] = useState<FileRow[]>(rowsOf(saved.files))
  const [pages, setPages] = useState<PageRow[]>(pageRows(saved.web ?? []))
  const [wishes, setWishes] = useState<Wishes>(wishesOf(saved.variables ?? []))
  /** Names that a file uses in a way that does not show, such as `environment: [KEY]`. */
  const [others, setOthers] = useState((saved.variables ?? []).map(({ name }) => name))
  const [origin, setOrigin] = useState<Service>()
  const [more, setMore] = useState(false)
  const [problem, setProblem] = useState<string>()
  const form = useRef<HTMLFormElement>(null)
  const navigate = useNavigate()
  const refresh = useRefresh()

  const values = Object.values(wishes).map(({ value }) => value ?? '')
  const names = [
    ...new Set([
      ...namesIn([compose]),
      ...files.flatMap(({ text }) => namesInFile(text)),
      ...values.flatMap(namesInFile),
      ...others,
    ]),
  ]

  const save = useMutation({
    mutationFn: async (content: TeamTemplateContent) => {
      if (id) {
        const params = { path: { id } }
        return (await client.PUT('/team-templates/{id}', { params, body: content })).data!
      }
      const body = { team_id: teamId, from_service_id: origin?.id ?? null, content }
      return (await client.POST('/team-templates', { body })).data!
    },
    onError: (error) => {
      if (!(error instanceof ApiError) || !error.field) return
      if (MORE.includes(error.field)) setMore(true)
      // The message stands at the field, which can be far above the button.
      const field = form.current?.elements.namedItem(error.field)
      if (field instanceof HTMLElement) field.focus()
    },
    onSuccess: async (answer, { name }) => {
      if (!('id' in answer)) return
      offerUndo(`${name} was saved.`, answer)
      await navigate({ to: '/templates/$slug', params: { slug: answer.id } })
      await refresh()
    },
  })

  const send = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault()
    const data = new FormData(event.currentTarget)
    const text = (name: string) => String(data.get(name) ?? '').trim()
    const next = filesOf(files)
    setProblem(next.problem)
    if (next.problem) return
    save.mutate({
      name: text('name'),
      description: text('description'),
      compose,
      files: next.files,
      variables: variablesOf(names, wishes),
      web: webOf(pages),
      open_ports: data.get('open_ports') === 'on',
      memory_mb: Number(text('memory_mb')) || null,
      timeout_seconds: Number(text('timeout_seconds')) || null,
    })
  }

  const { error } = save
  return (
    <form
      ref={form}
      className="grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_26rem]"
      onSubmit={send}
    >
      <Card>
        {team}
        {!id && (
          <StartFrom
            teamId={teamId}
            chosen={origin}
            take={(service, shown) => {
              setOrigin(service)
              setCompose(shown.compose)
              setFiles(rowsOf(shown.files))
              const web = (service.settings as { web?: Parameters<typeof pageRows>[0] }).web
              setPages(pageRows(web ?? []))
            }}
          />
        )}
        <Field label="Name" name="name" required defaultValue={saved.name} error={error} />
        <Field
          label="Description"
          name="description"
          maxLength={300}
          defaultValue={saved.description ?? ''}
          hint="What it is for, so that others find it."
          error={error}
        />
        <TextArea
          label="Compose file"
          name="compose"
          required
          rows={18}
          value={compose}
          onChange={(event) => setCompose(event.target.value)}
          placeholder={
            'services:\n  web:\n    image: ghost:6\n    ports: ["2368"]\n    environment:\n      url: https://${HOST}'
          }
          hint={'Write ${NAME} for everything that differs from install to install.'}
          error={error}
        />
        <Files rows={files} change={setFiles} />
      </Card>
      <Card>
        <Variables
          names={names}
          wishes={wishes}
          pages={pages}
          change={(name, wish) => setWishes({ ...wishes, [name]: wish })}
          add={(name) => setOthers([...others, name])}
        />
        <Pages rows={pages} change={setPages} />
        <details
          open={more}
          onToggle={(event) => setMore(event.currentTarget.open)}
          // A field that is wrong must not stay hidden.
          onInvalidCapture={() => setMore(true)}
        >
          <summary className="cursor-pointer">More settings</summary>
          <div className="mt-4 flex flex-col gap-4">
            <Check
              label="Open its ports on the server"
              name="open_ports"
              defaultChecked={saved.open_ports}
              hint="Everyone on the internet can then reach them. Websites do not need it."
            />
            <Field
              label="Memory in MB for each service"
              name="memory_mb"
              type="number"
              min={16}
              defaultValue={saved.memory_mb ?? 1024}
              hint="For those without a limit of their own in the file."
              error={error}
            />
            <Field
              label="Seconds until everything must work"
              name="timeout_seconds"
              type="number"
              min={1}
              max={3600}
              defaultValue={saved.timeout_seconds ?? 300}
              hint="An install that takes longer has failed."
              error={error}
            />
          </div>
        </details>
        <Problem error={problem ? new Error(problem) : undefined} />
        <Problem error={error} fields={SHOWN} />
        <Submit pending={save.isPending}>Save template</Submit>
      </Card>
    </form>
  )
}

const rowsOf = (files: Record<string, string> | undefined): FileRow[] =>
  Object.entries(files ?? {}).map(([path, text]) => ({ path, text }))

type StartProps = {
  teamId: string
  chosen: Service | undefined
  take: (service: Service, shown: { compose: string; files: Record<string, string> }) => void
}

/** Fills the form from a Compose project that works already. */
function StartFrom({ teamId, chosen, take }: StartProps) {
  const can = useCan()
  const projects = useProjects().data ?? []
  const services = useServices().data ?? []
  const [picked, setPicked] = useState('')
  const show = api.useMutation('post', '/compose/{id}/show', {
    // It can hold passwords.
    gcTime: 0,
    onSuccess: (answer, { params }) => {
      const service = services.find(({ id }) => id === params.path.id)
      if (service && 'compose' in answer) take(service, answer)
    },
  })
  const fits = services.filter(({ kind, source, project_id, environment_id }) => {
    const project = projects.find(({ id }) => id === project_id)
    const place = { team_id: teamId, project_id, environment_id }
    return (
      kind === 'compose' &&
      (!source || source.kind === 'inline') &&
      project?.team_id === teamId &&
      can('services.update', place) &&
      can('env_vars.update', place)
    )
  })
  if (fits.length === 0) return null
  const project = (one: Service) => projects.find(({ id }) => id === one.project_id)?.name
  return (
    <div className="flex flex-col gap-2 border-b border-line pb-5">
      <div className="flex items-end gap-2">
        <div className="min-w-0 flex-1">
          <Select
            label="Start from one of your Compose projects"
            value={picked}
            onChange={(event) => setPicked(event.target.value)}
          >
            <option value="">Choose one</option>
            {fits.map((one) => (
              <option key={one.id} value={one.id}>
                {one.name} ({project(one)})
              </option>
            ))}
          </Select>
        </div>
        <Button
          look="plain"
          className="h-10"
          disabled={!picked || show.isPending}
          onClick={() => show.mutate({ params: { path: { id: picked } } })}
        >
          Use its file
        </Button>
      </div>
      <output className="text-muted">
        {chosen
          ? `This is the file of ${chosen.name}. The values of its env vars were left out.`
          : 'Or paste a file below.'}
      </output>
      <Problem error={show.error} />
    </div>
  )
}

const FROM: Record<ValueFrom, string> = {
  person: 'Ask at the install',
  password: 'A new password each time',
  address: 'Its web address',
  fixed: 'Always the same',
}

type VariablesProps = {
  names: string[]
  wishes: Wishes
  pages: PageRow[]
  change: (name: string, wish: Wishes[string]) => void
  add: (name: string) => void
}

/** One row for each `${NAME}`. They come from the file, so there is nothing to keep in step. */
function Variables({ names, wishes, pages, change, add }: VariablesProps) {
  const [more, setMore] = useState('')
  const sites = [...new Set(pages.map(({ service }) => service.trim()).filter(Boolean))]
  return (
    <fieldset className="flex min-w-0 flex-col gap-3">
      <legend className="mb-1">{'What each ${NAME} gets'}</legend>
      <p className="text-muted">
        A template never holds passwords or keys. Let Podnest make them, or ask for them.
      </p>
      {names.map((name) => {
        const wish = wishes[name] ?? guess(name)
        const set = (some: Partial<Wishes[string]>) => change(name, { ...wish, ...some })
        return (
          <fieldset
            key={name}
            aria-label={name}
            className="flex min-w-0 flex-col gap-3 rounded-md border border-line bg-raised p-3"
          >
            <code className="font-mono wrap-anywhere">{name}</code>
            <Select
              label="Value"
              value={wish.from}
              onChange={(event) => set({ from: event.target.value as ValueFrom, value: null })}
            >
              {Object.entries(FROM).map(([from, title]) => (
                <option key={from} value={from}>
                  {title}
                </option>
              ))}
            </Select>
            {wish.from === 'person' && (
              <>
                <Field
                  label="Filled in at first with"
                  value={wish.value ?? ''}
                  autoCapitalize="none"
                  onChange={(event) => set({ value: event.target.value })}
                />
                <Check
                  label="Needed"
                  checked={wish.required ?? false}
                  onChange={(event) => set({ required: event.target.checked })}
                />
              </>
            )}
            {wish.from === 'fixed' && (
              <Field
                label="Text"
                value={wish.value ?? ''}
                autoCapitalize="none"
                hint={'It can use other names, such as https://${HOST}.'}
                onChange={(event) => set({ value: event.target.value })}
              />
            )}
            {wish.from === 'address' && sites.length > 1 && (
              <Select
                label="Of the page"
                value={wish.service ?? sites[0]}
                onChange={(event) => set({ service: event.target.value })}
              >
                {sites.map((service) => (
                  <option key={service}>{service}</option>
                ))}
              </Select>
            )}
          </fieldset>
        )
      })}
      <div className="flex items-end gap-2">
        <div className="min-w-0 flex-1">
          <Field
            label="Another name"
            value={more}
            autoCapitalize="characters"
            pattern="[A-Za-z_][A-Za-z0-9_]*"
            onChange={(event) => setMore(event.target.value)}
          />
        </div>
        <Button
          look="plain"
          className="h-10"
          disabled={!/^[A-Za-z_]\w*$/.test(more) || names.includes(more)}
          onClick={() => {
            add(more)
            setMore('')
          }}
        >
          Add
        </Button>
      </div>
    </fieldset>
  )
}

/** Which services are websites. An install gets its own addresses, so there is no domain here. */
function Pages({ rows, change }: { rows: PageRow[]; change: (rows: PageRow[]) => void }) {
  const set = (at: number, some: Partial<PageRow>) =>
    change(rows.map((row, n) => (n === at ? { ...row, ...some } : row)))
  return (
    <fieldset className="flex min-w-0 flex-col items-start gap-3">
      <legend className="mb-1">Pages for visitors</legend>
      <p className="text-muted">
        Without one, Podnest takes the only service with an open port, if there is just one.
      </p>
      {rows.map((row, at) => (
        <fieldset
          key={at}
          aria-label={`Page ${at + 1}`}
          className="flex w-full min-w-0 flex-col gap-3"
        >
          <div className="grid gap-3 sm:grid-cols-2">
            <Field
              label="Service"
              required
              autoCapitalize="none"
              placeholder="web"
              value={row.service}
              onChange={(event) => set(at, { service: event.target.value })}
            />
            <Field
              label="Port"
              type="number"
              required
              min={1}
              max={65535}
              value={row.port}
              onChange={(event) => set(at, { port: event.target.value })}
            />
          </div>
          <Field
            label="Health check path"
            required
            hint="An install is ready when it answers."
            value={row.path}
            onChange={(event) => set(at, { path: event.target.value })}
          />
          <Button
            look="danger-soft"
            className="self-start"
            aria-label={`Remove page ${at + 1}`}
            onClick={() => change(rows.filter((_, n) => n !== at))}
          >
            Remove
          </Button>
        </fieldset>
      ))}
      <Button look="plain" onClick={() => change([...rows, { service: '', port: '', path: '/' }])}>
        Add page
      </Button>
    </fieldset>
  )
}
