import { useNavigate, useParams } from '@tanstack/react-router'
import { type ReactNode, useRef, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type {
  Environment,
  InstalledTemplate,
  Project,
  TemplateDetails,
  TemplateVariable,
} from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Select } from '../../ui/fields'
import { Copy } from '../domains/Copy'
import { useEnvironments, useProjects, useRefresh } from '../projects/data'
import { Trail } from '../projects/tabs'
import { useTemplate } from './data'
import { needText, valuesOf, webAddress } from './words'

export default function OneTemplate() {
  const { slug = '' } = useParams({ strict: false }) as { slug?: string }
  const template = useTemplate(slug)
  // It stays here until the person has read the passwords, which no other page can show.
  const [made, setMade] = useState<InstalledTemplate>()
  return (
    <div>
      <Trail steps={[{ to: '/templates', title: 'One-click services' }]} />
      <Load query={template}>
        {(found) => (
          <Screen title={made ? `${found.name} is being installed` : `Install ${found.name}`}>
            {made ? (
              <Made installed={made} />
            ) : (
              <>
                <Details template={found} />
                <Install template={found} onMade={setMade} />
              </>
            )}
          </Screen>
        )}
      </Load>
    </div>
  )
}

function Details({ template }: { template: TemplateDetails }) {
  const { checked_at } = template
  return (
    <>
      <p className="wrap-anywhere">{template.description}</p>
      <Panel>
        <dl className="grid gap-x-6 gap-y-3 sm:grid-cols-[10rem_1fr]">
          <Item title="Version">{template.version}</Item>
          {checked_at && (
            <Item title="Last tested">
              <time dateTime={new Date(checked_at).toISOString()}>
                {new Date(checked_at).toLocaleDateString()}
              </time>
            </Item>
          )}
          {template.needs.length > 0 && (
            <Item title="Needs">
              <ul>
                {template.needs.map((need) => (
                  <li key={need}>{needText(need)}</li>
                ))}
              </ul>
            </Item>
          )}
          <Item title="More">
            <span className="flex flex-wrap gap-x-4">
              <Outside to={template.docs}>Its own guide</Outside>
              <Outside to={template.source}>Where it comes from ({template.license})</Outside>
            </span>
          </Item>
        </dl>
        <details className="mt-4">
          <summary className="cursor-pointer text-muted">Docker Compose file</summary>
          <pre className="mt-2 overflow-x-auto contain-inline-size font-mono">
            {template.compose}
          </pre>
        </details>
      </Panel>
    </>
  )
}

function Item({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="contents">
      <dt className="text-muted">{title}</dt>
      <dd className="min-w-0 wrap-anywhere">{children}</dd>
    </div>
  )
}

function Outside({ to, children }: { to: string | null | undefined; children: ReactNode }) {
  const href = webAddress(to)
  if (!href) return null
  return (
    <a href={href} target="_blank" rel="noreferrer" className="underline">
      {children}
    </a>
  )
}

type InstallProps = { template: TemplateDetails; onMade: (made: InstalledTemplate) => void }

function Install(props: InstallProps) {
  const projects = useProjects()
  const [chosen, setChosen] = useState<string>()
  return (
    <Load query={projects}>
      {(all) => {
        const project = all.find(({ id }) => id === chosen) ?? all[0]
        if (!project) return <Empty>Create a project first. Every service is in one.</Empty>
        return (
          <section aria-labelledby="install" className="flex max-w-lg flex-col gap-4">
            <h2 id="install" className="font-medium">
              Where it goes
            </h2>
            <Select
              label="Project"
              value={project.id}
              onChange={(event) => setChosen(event.target.value)}
            >
              {all.map(({ id, name }) => (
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
          <InstallForm environments={allowed} {...props} />
        )
      }}
    </Load>
  )
}

function InstallForm(props: InstallProps & { environments: Environment[] }) {
  const { template, environments, onMade } = props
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
      onSubmit={(event) => {
        event.preventDefault()
        if (sent.current) return
        sent.current = true
        const form = new FormData(event.currentTarget)
        install.mutate({
          params: { path: { slug: template.slug } },
          body: {
            name: String(form.get('name')),
            environment_id: String(form.get('environment_id')),
            variables: valuesOf(template.variables, form),
          },
        })
      }}
    >
      <Select label="Environment" name="environment_id">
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
      {template.variables.map((variable) => (
        <Asked key={variable.name} variable={variable} />
      ))}
      <Problem error={install.error} fields={['name']} />
      <div>
        <Button type="submit" disabled={install.isPending}>
          Install
        </Button>
      </div>
    </form>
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
      hint={required ? undefined : 'Can stay as it is.'}
    />
  )
}

function Made({ installed }: { installed: InstalledTemplate }) {
  const navigate = useNavigate()
  return (
    <Panel>
      <div className="flex flex-col items-start gap-4">
        <div>
          <p className="font-medium">Save these now</p>
          <p className="text-muted">
            Podnest made them for this service. Passwords are not shown again.
          </p>
        </div>
        <dl className="grid gap-x-6 gap-y-3 sm:grid-cols-[auto_1fr]">
          {Object.entries(installed.made ?? {}).map(([name, value]) => (
            <Item key={name} title={name}>
              <Copy text={value} label={name} />
            </Item>
          ))}
        </dl>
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
      </div>
    </Panel>
  )
}
