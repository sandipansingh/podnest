import { Link, useNavigate, useParams } from '@tanstack/react-router'
import { BookOpen, ChevronRight, Pencil, Trash2, TriangleAlert } from 'lucide-react'
import { useRef, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type {
  Environment,
  InstalledTemplate,
  Project,
  TemplateDetails,
  TemplateVariable,
} from '../../api/schema'
import { Button, buttonLook, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Facts, Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { useNow } from '../../ui/now'
import { List, Row } from '../../ui/Table'
import { Copy, CopyButton } from '../../ui/Copy'
import { Tile } from '../../ui/Tile'
import { Trail } from '../../ui/Trail'
import { Registries } from '../compose/StackFields'
import { ago } from '../deploys/words'
import { useEnvironments, useProjects, useRefresh } from '../projects/data'
import { choicesFor } from '../projects/server-choice'
import { ServerChoice } from '../projects/ServerChoice'
import { useServers } from '../servers/data'
import { useMemoryCheck, useTemplate } from './data'
import { InstallBackups, usual, useInstallBackups } from './InstallBackups'
import { markFor } from './marks'
import { Parts } from './Parts'
import { memoryText, needText, valuesOf, webAddress, WHO_USES_THEM } from './words'

export default function OneTemplate() {
  const { slug = '' } = useParams({ strict: false }) as { slug?: string }
  const template = useTemplate(slug)
  // It stays here until the person has read the passwords, which no other page can show.
  const [made, setMade] = useState<InstalledTemplate>()
  return (
    <>
      <Trail steps={[{ to: '/templates', title: 'One-click services' }]} />
      <Load query={template}>
        {(found) => (
          <Screen
            title={made ? `${found.name} is being installed` : found.name}
            icon={<Tile size="large" mark={markFor(found.slug)} name={found.name} />}
            about={found.description}
            actions={
              !made && (found.team_id ? <Own template={found} /> : <Guide to={found.docs} />)
            }
          >
            {made ? (
              <Made installed={made} />
            ) : (
              <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,1fr)_24rem]">
                <Details template={found} />
                <Install template={found} onMade={setMade} />
              </div>
            )}
          </Screen>
        )}
      </Load>
    </>
  )
}

function Guide({ to }: { to: string | null | undefined }) {
  const href = webAddress(to)
  if (!href) return null
  return (
    <a href={href} target="_blank" rel="noreferrer" className={buttonLook('plain')}>
      <BookOpen size={16} />
      Its own guide
    </a>
  )
}

/** What only the team's own templates have. */
function Own({ template }: { template: TemplateDetails }) {
  const { slug: id, name, team_id } = template
  const can = useCan()
  const navigate = useNavigate()
  const refresh = useRefresh()
  const [asks, setAsks] = useState(false)
  const remove = api.useMutation('delete', '/team-templates/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${name} was deleted.`, answer)
      // Away first, or this page asks for what is gone.
      await navigate({ to: '/templates' })
      await refresh()
    },
  })
  if (!can('services.update', { team_id: team_id! })) return null
  return (
    <>
      <Link
        to="/templates/own/$templateId"
        params={{ templateId: id }}
        className={buttonLook('plain')}
      >
        <Pencil size={16} />
        Edit
      </Link>
      <Button look="danger-soft" onClick={() => setAsks(true)}>
        <Trash2 size={16} />
        Delete
      </Button>
      {asks && (
        <Confirm
          title={`Delete ${name}?`}
          action="Delete template"
          look="danger"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { id } } })}
          close={() => setAsks(false)}
        >
          <p>Services made from it keep running, but get no more updates.</p>
        </Confirm>
      )}
    </>
  )
}

function Details({ template }: { template: TemplateDetails }) {
  const { checked_at } = template
  const now = useNow()
  const source = webAddress(template.source)
  return (
    <div className="flex min-w-0 flex-col gap-6 max-lg:order-last">
      <Facts
        facts={[
          { title: 'Version', value: template.version },
          ...(template.uses_mb
            ? [{ title: 'Memory after its start', value: `About ${memoryText(template.uses_mb)}` }]
            : []),
          ...(template.team_id
            ? [{ title: 'Where it comes from', value: 'Your team wrote it' }]
            : [
                {
                  title: 'Last tested',
                  value: checked_at ? (
                    <time
                      dateTime={new Date(checked_at).toISOString()}
                      title={new Date(checked_at).toLocaleString()}
                    >
                      {ago(checked_at, now)}
                    </time>
                  ) : (
                    '–'
                  ),
                },
                {
                  title: 'Where it comes from',
                  value: source ? (
                    <a href={source} target="_blank" rel="noreferrer" className="underline">
                      Template ({template.license})
                    </a>
                  ) : (
                    template.license
                  ),
                },
              ]),
        ]}
      />
      {template.needs.length > 0 && (
        <Section title="Good to know first">
          <List>
            {template.needs.map((need) => (
              <Row
                key={need}
                title={
                  <span className="flex items-center gap-3">
                    <TriangleAlert size={16} className="shrink-0 text-muted" />
                    {needText(need)}
                  </span>
                }
              />
            ))}
          </List>
        </Section>
      )}
      <Parts compose={template.compose} />
      <details className="group rounded-lg border border-line bg-panel">
        <summary className="flex cursor-pointer list-none items-center gap-2 rounded-lg px-4 py-3 text-muted transition-colors hover:text-text [&::-webkit-details-marker]:hidden">
          <ChevronRight
            size={16}
            className="shrink-0 group-open:rotate-90 motion-safe:transition-transform"
          />
          Docker Compose file
        </summary>
        <pre className="overflow-x-auto border-t border-line p-4 font-mono contain-inline-size">
          {template.compose}
        </pre>
      </details>
    </div>
  )
}

type InstallProps = { template: TemplateDetails; onMade: (made: InstalledTemplate) => void }

function Install(props: InstallProps) {
  const projects = useProjects()
  const [chosen, setChosen] = useState<string>()
  return (
    <Load query={projects}>
      {(all) => {
        // A team's own template stays in the team.
        const { team_id: owner } = props.template
        const fits = all.filter(({ team_id }) => !owner || team_id === owner)
        const project = fits.find(({ id }) => id === chosen) ?? fits[0]
        if (!project) return <Empty>Create a project first. Every service is in one.</Empty>
        return (
          <section
            aria-labelledby="install"
            className="flex min-w-0 flex-col gap-4 rounded-lg border border-line bg-raised p-5 shadow-card"
          >
            <h2 id="install" className="text-base font-semibold">
              Install {props.template.name}
            </h2>
            <Select
              label="Project"
              value={project.id}
              onChange={(event) => setChosen(event.target.value)}
            >
              {fits.map(({ id, name }) => (
                <option key={id} value={id}>
                  {name}
                </option>
              ))}
            </Select>
            <InProject project={project} {...props} />
          </section>
        )
      }}
    </Load>
  )
}

function InProject({ project, ...props }: InstallProps & { project: Project }) {
  const environments = useEnvironments(project.id)
  const can = useCan()
  const place = { team_id: project.team_id, project_id: project.id }
  return (
    <Load query={environments}>
      {(all) => {
        const allowed = all.filter(({ id }) =>
          can('services.create', { ...place, environment_id: id }),
        )
        return allowed.length === 0 ? (
          <Empty>Your role does not allow new services in this project.</Empty>
        ) : (
          <InstallForm
            // The registries and the places for backups belong to the team.
            key={project.team_id}
            teamId={project.team_id}
            environments={allowed}
            {...props}
          />
        )
      }}
    </Load>
  )
}

function InstallForm(props: InstallProps & { teamId: string; environments: Environment[] }) {
  const { template, teamId, environments, onMade } = props
  const [registries, setRegistries] = useState<string[]>([])
  const [environmentId, setEnvironmentId] = useState<string>()
  // The one that was chosen may be in another project.
  const environment = environments.find(({ id }) => id === environmentId) ?? environments[0]!
  const [backups, setBackups] = useState(usual)
  const places = useInstallBackups(
    {
      team_id: teamId,
      project_id: environment.project_id,
      environment_id: environment.id,
    },
    backups,
  )
  const servers = choicesFor(useServers().data ?? [], teamId)
  const [serverId, setServerId] = useState<string>()
  // The same one that `ServerChoice` shows before anybody chooses.
  const server = servers.find(({ id }) => id === serverId) ?? servers.find(({ off }) => !off)
  const navigate = useNavigate()
  const refresh = useRefresh()
  // A second click can come before the button is off, and would install it twice.
  const sent = useRef(false)
  // `gcTime` forgets the passwords as soon as this page is closed.
  const install = api.useMutation('post', '/templates/{slug}/install', {
    gcTime: 0,
    onSuccess: async (answer) => {
      if (!('id' in answer)) return
      const made = answer.made ?? {}
      if (Object.keys(made).length > 0) onMade({ id: answer.id, made })
      else {
        await navigate({
          to: '/templates/installed/$serviceId',
          params: { serviceId: answer.id },
        })
      }
      await refresh()
    },
    onError: () => {
      sent.current = false
    },
  })
  return (
    <form
      className="flex flex-col gap-4"
      onChange={(event) => {
        const chosen = new FormData(event.currentTarget).get('server_id')
        if (chosen) setServerId(String(chosen))
      }}
      onSubmit={(event) => {
        event.preventDefault()
        if (sent.current) return
        sent.current = true
        const form = new FormData(event.currentTarget)
        const server = form.get('server_id')
        install.mutate({
          params: { path: { slug: template.slug } },
          body: {
            name: String(form.get('name')),
            environment_id: String(form.get('environment_id')),
            ...(server && { server_id: String(server) }),
            variables: valuesOf(template.variables, form),
            registries,
            ...(template.keeps_data && places.chosen && { backups: places.chosen }),
          },
        })
      }}
    >
      <Select
        label="Environment"
        name="environment_id"
        value={environment.id}
        onChange={(event) => setEnvironmentId(event.target.value)}
      >
        {environments.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </Select>
      <Field
        label="Name"
        name="name"
        required
        defaultValue={template.name}
        hint="Its address is made from it."
        error={install.error}
      />
      <ServerChoice teamId={teamId} error={install.error} />
      <TooLittleMemory template={template} serverId={server?.id} />
      {template.variables.map((variable) => (
        <Asked key={variable.name} variable={variable} />
      ))}
      <Registries teamId={teamId} chosen={registries} change={setRegistries} who={WHO_USES_THEM} />
      {template.keeps_data && (
        <InstallBackups of={places} wish={backups} error={install.error} change={setBackups} />
      )}
      <Problem error={install.error} fields={['name', 'server_id', 'store_id', 'schedule']} />
      <Button
        look="go"
        type="submit"
        className="mt-1 h-10"
        disabled={install.isPending || (template.keeps_data && places.isPending)}
      >
        Install
      </Button>
    </form>
  )
}

/** Only a warning: what is free can change, and some services can do with less. */
function TooLittleMemory(props: { template: TemplateDetails; serverId: string | undefined }) {
  const { data } = useMemoryCheck(props.template, props.serverId)
  if (!data?.too_little || !data.uses_mb) return null
  return (
    <p role="status" className="flex gap-3">
      <TriangleAlert size={16} className="mt-0.5 shrink-0 text-muted" />
      <span>
        It uses about {memoryText(data.uses_mb)} of memory right after its start, and this server
        has less than that free. It and other apps there may stop.
      </span>
    </p>
  )
}

function Asked({ variable }: { variable: TemplateVariable }) {
  const { name, required, secret } = variable
  return (
    <Field
      label={name}
      name={`var ${name}`}
      required={required}
      defaultValue={variable.default ?? ''}
      type={secret ? 'password' : 'text'}
      autoComplete={secret ? 'new-password' : 'off'}
      hint={required ? undefined : variable.default ? 'Can stay as it is.' : 'Optional'}
    />
  )
}

function Made({ installed }: { installed: InstalledTemplate }) {
  const navigate = useNavigate()
  const made = Object.entries(installed.made ?? {})
  const all = made.map(([name, value]) => `${name}=${value}`).join('\n')
  return (
    <div className="flex max-w-3xl flex-col items-start gap-5">
      <div className="w-full">
        <Section
          title="Save these now"
          about="Podnest made them for this service. Passwords are not shown again."
        >
          <List>
            {made.map(([name, value]) => (
              <li
                key={name}
                className="grid gap-x-6 gap-y-1 px-4 py-3 md:grid-cols-[minmax(0,16rem)_minmax(0,1fr)] md:items-center"
              >
                <code className="font-mono text-muted wrap-anywhere">{name}</code>
                <Copy text={value} label={name} />
              </li>
            ))}
          </List>
        </Section>
      </div>
      <div className="flex flex-wrap gap-2">
        <Button
          onClick={() =>
            navigate({
              to: '/templates/installed/$serviceId',
              params: { serviceId: installed.id },
            })
          }
        >
          I saved them
        </Button>
        <CopyButton text={all} label="all of them">
          Copy all
        </CopyButton>
      </div>
    </div>
  )
}
