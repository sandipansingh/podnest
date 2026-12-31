import { type FormEvent, type ReactNode, useId, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { EditSiteRules, Project, Service, SiteRules as Rules } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus, Select, TextArea } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { headersOf, linesOf, textOf } from './rules'

/** Who gets in at an app, and what visitors see instead of it. */
export default function SiteRules({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const query = api.useQuery('get', '/services/{id}/site-rules', {
    params: { path: { id: app.id } },
  })
  const mayEdit = can('services.update', {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  })
  return (
    <div className="flex flex-col gap-10">
      <p className="text-muted">These rules hold at every address of this app.</p>
      <Load query={query}>
        {(rules) => {
          const part = { app, rules, mayEdit }
          // New values from the server, for example after an undo, start each form again.
          const saved = (value: unknown) => JSON.stringify(value)
          return (
            <>
              <Maintenance {...part} />
              <Password key={`password ${saved(rules.login)}`} {...part} />
              <Addresses key={`ips ${saved([rules.allow_ips, rules.block_ips])}`} {...part} />
              <Headers key={`headers ${saved(rules.headers)}`} {...part} />
              <Pages key={`pages ${saved(rules.pages)}`} {...part} />
            </>
          )
        }}
      </Load>
    </div>
  )
}

type Part = { app: Service; rules: Rules; mayEdit: boolean }

function useSave(app: Service, done?: () => void) {
  const refresh = useRefresh()
  // `gcTime` forgets the password as soon as the page is closed.
  const save = api.useMutation('patch', '/services/{id}/site-rules', {
    gcTime: 0,
    onSuccess: async (answer) => {
      done?.()
      offerUndo('Saved. It takes a few seconds until visitors notice.', answer)
      await refresh()
    },
  })
  const send = (body: EditSiteRules) => save.mutate({ params: { path: { id: app.id } }, body })
  return { send, error: save.error, pending: save.isPending, reset: save.reset }
}

function Section(props: { title: string; about: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex max-w-lg flex-col items-stretch gap-3">
      <h2 id={id} className="font-medium">
        {props.title}
      </h2>
      <p className="text-muted">{props.about}</p>
      {props.children}
    </section>
  )
}

const read = (event: FormEvent<HTMLFormElement>) => {
  event.preventDefault()
  const form = new FormData(event.currentTarget)
  return (name: string) => String(form.get(name) ?? '')
}

function Maintenance({ app, rules, mayEdit }: Part) {
  const [asking, setAsking] = useState(false)
  const save = useSave(app, () => setAsking(false))
  const on = rules.maintenance
  return (
    <Section
      title="Maintenance"
      about={
        on
          ? 'Maintenance is on. Everyone sees the maintenance page instead of the app.'
          : 'Show everyone a page instead of the app while you work on it. The app keeps running.'
      }
    >
      {mayEdit && (
        <Button
          look="plain"
          className="self-start"
          disabled={save.pending}
          onClick={() => (on ? save.send({ maintenance: false }) : setAsking(true))}
        >
          {on ? 'End maintenance' : 'Start maintenance'}
        </Button>
      )}
      {!asking && <Problem error={save.error} />}
      {asking && (
        <Confirm
          title={`Start maintenance for ${app.name}?`}
          action="Start maintenance"
          pending={save.pending}
          error={save.error}
          onConfirm={() => save.send({ maintenance: true })}
          close={() => {
            save.reset()
            setAsking(false)
          }}
        >
          <p>Visitors can no longer use the app until you end it.</p>
        </Confirm>
      )}
    </Section>
  )
}

function Password({ app, rules, mayEdit }: Part) {
  const [open, setOpen] = useState<'change' | 'remove'>()
  const save = useSave(app, () => setOpen(undefined))
  const { login } = rules
  const close = () => {
    save.reset()
    setOpen(undefined)
  }
  return (
    <Section
      title="Password"
      about={
        login
          ? `Visitors need the password of ${login.username}.`
          : 'Everyone can open this app without a password.'
      }
    >
      {mayEdit && open !== 'change' && (
        <div className="flex gap-2">
          <Button look="plain" onClick={() => setOpen('change')}>
            {login ? 'Change password' : 'Set a password'}
          </Button>
          {login && (
            <Button look="plain" onClick={() => setOpen('remove')}>
              Remove password
            </Button>
          )}
        </div>
      )}
      {open === 'change' && (
        <form
          className="flex flex-col gap-4"
          onSubmit={(event) => {
            const value = read(event)
            save.send({ login: { username: value('username'), password: value('password') } })
          }}
        >
          <Field
            ref={focus}
            label="Name"
            name="username"
            required
            autoCapitalize="none"
            autoComplete="off"
            defaultValue={login?.username}
            error={save.error}
          />
          <Field
            label="Password"
            name="password"
            type="password"
            required
            autoComplete="new-password"
            hint="At least 8 characters. Use a long one, because Podnest does not limit how often somebody can try. It cannot be shown again."
            error={save.error}
          />
          <Problem error={save.error} fields={['username', 'password']} />
          <div className="flex gap-2">
            <Button type="submit" disabled={save.pending}>
              Save password
            </Button>
            <Button look="plain" onClick={close}>
              Cancel
            </Button>
          </div>
        </form>
      )}
      {open === 'remove' && (
        <Confirm
          title={`Remove the password of ${app.name}?`}
          action="Remove password"
          pending={save.pending}
          error={save.error}
          onConfirm={() => save.send({ login: null })}
          close={close}
        >
          <p>Everyone who gets to this app can open it.</p>
        </Confirm>
      )}
    </Section>
  )
}

function Addresses({ app, rules, mayEdit }: Part) {
  const save = useSave(app)
  return (
    <Section
      title="IP addresses"
      about="Write one per line, such as 203.0.113.7, or 203.0.113.0/24 for a range. Podnest cannot tell visitors who come by IPv6 apart yet, so any address here keeps all of them out. If another service such as Cloudflare passes visitors on, Podnest sees the address of that service."
    >
      <form
        onSubmit={(event) => {
          const value = read(event)
          save.send({ allow_ips: linesOf(value('allow')), block_ips: linesOf(value('block')) })
        }}
      >
        <fieldset disabled={!mayEdit} className="flex flex-col gap-4">
          <TextArea
            label="Only let in"
            name="allow"
            hint="Empty lets everyone in."
            defaultValue={rules.allow_ips.join('\n')}
          />
          <TextArea
            label="Keep out"
            name="block"
            hint="These never get in, also if they are in the list above."
            defaultValue={rules.block_ips.join('\n')}
          />
          <Problem error={save.error} />
          {mayEdit && (
            <Button type="submit" disabled={save.pending} className="self-start">
              Save addresses
            </Button>
          )}
        </fieldset>
      </form>
    </Section>
  )
}

function Headers({ app, rules, mayEdit }: Part) {
  const save = useSave(app)
  const [wrong, setWrong] = useState<string>()
  return (
    <Section
      title="Headers"
      about="Added to every answer of this app. The same header on a domain wins."
    >
      <form
        onSubmit={(event) => {
          const typed = headersOf(read(event)('headers'))
          setWrong('wrong' in typed ? typed.wrong : undefined)
          if ('headers' in typed) save.send({ headers: typed.headers })
        }}
      >
        <fieldset disabled={!mayEdit} className="flex flex-col gap-4">
          <TextArea
            label="One header per line"
            name="headers"
            placeholder="X-Frame-Options: DENY"
            defaultValue={textOf(rules.headers)}
            error={save.error}
          />
          {wrong && (
            <Problem error={new Error(`"${wrong}" is not a header, or it is there twice.`)} />
          )}
          <Problem error={save.error} fields={['headers']} />
          {mayEdit && (
            <Button type="submit" disabled={save.pending} className="self-start">
              Save headers
            </Button>
          )}
        </fieldset>
      </form>
    </Section>
  )
}

const PAGES = {
  maintenance: 'Maintenance',
  '404': 'Error 404, not found',
  '5xx': 'All errors of the server, 500 to 599',
}

function Pages({ app, rules, mayEdit }: Part) {
  const save = useSave(app)
  // Also those that were set with the API, such as 403.
  const names = { ...Object.fromEntries(Object.keys(rules.pages).map((n) => [n, n])), ...PAGES }
  const [name, setName] = useState('maintenance')
  const page = rules.pages[name]
  const { [name]: _, ...others } = rules.pages
  return (
    <Section
      title="Own pages"
      about="HTML that people see instead of an error or during maintenance. Programs still get what the app answers."
    >
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          const html = read(event)('html')
          save.send({ pages: html.trim() ? { ...others, [name]: html } : others })
        }}
      >
        <Select
          label="Page"
          value={name}
          onChange={(event) => {
            save.reset()
            setName(event.target.value)
          }}
        >
          {Object.entries(names).map(([value, title]) => (
            <option key={value} value={value}>
              {title}
              {value in rules.pages ? ' (set)' : ''}
            </option>
          ))}
        </Select>
        <TextArea
          key={name}
          label="HTML"
          name="html"
          rows={8}
          readOnly={!mayEdit}
          hint="Leave it empty for the usual page. At most 64 KB."
          defaultValue={page}
        />
        <Problem error={save.error} />
        {mayEdit && (
          <Button type="submit" disabled={save.pending} className="self-start">
            Save page
          </Button>
        )}
      </form>
    </Section>
  )
}
