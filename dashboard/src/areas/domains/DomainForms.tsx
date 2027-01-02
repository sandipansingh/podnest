import { useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useId, useState } from 'react'
import { ApiError, api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { Window } from '../../ui/Window'
import { DOMAINS } from './data'
import {
  BY_SETTINGS,
  changesOf,
  type Domain,
  pageChoices,
  pagesOf,
  readHeaders,
  readPage,
  writeHeaders,
} from './domain'
import { readHost, readName } from './host'
import { nounOf } from '../projects/noun'

const text = (form: FormData, name: string) => String(form.get(name) ?? '').trim()
const wrong = (field: string, message: string) => new ApiError('invalid', message, field)

/** The domain to lead visitors to, or an error for the field. Empty if there is none. */
function readTarget(form: FormData, own: string): string | ApiError {
  if (!form.has('redirect_to')) return ''
  const { host, problem } = readHost(text(form, 'redirect_to'))
  if (problem !== undefined) return wrong('redirect_to', problem)
  return host === own ? wrong('redirect_to', 'It cannot lead to itself.') : host
}

/** Made of several services, which can each have pages. */
const isProject = ({ kind }: Service) => kind === 'compose' || kind === 'template'

/** The pages of a project, once they are known. Nothing for an app. */
function usePages(app: Service | undefined) {
  const parts = api.useQuery(
    'get',
    '/compose/{id}/services',
    { params: { path: { id: app?.id ?? '' } } },
    { enabled: app !== undefined && isProject(app) },
  )
  return parts.data && pagesOf(parts.data.items)
}

type PageProps = { choices: ReturnType<typeof pageChoices>; error: unknown }

/** Which page of a project visitors of a domain see. */
function PageChoice({ choices, error }: PageProps) {
  return (
    <Select
      // The list comes later than the window.
      key={choices.all.length}
      label="Page"
      name="service"
      defaultValue={choices.now}
      hint="The service and its port that answer this domain."
      error={error}
    >
      {choices.all.map(({ value, name }) => (
        <option key={value} value={value}>
          {name}
        </option>
      ))}
    </Select>
  )
}

type AddProps = {
  /** Where the domain can lead. With one, there is nothing to choose. */
  apps: Service[]
  /** The domains that an app already has. */
  taken: (app: string) => Domain[]
  /** Gets the ID of the new domain. */
  added: (domain: string) => void
  close: () => void
}

export function AddDomain({ apps, taken, added, close }: AddProps) {
  const queries = useQueryClient()
  const [mistake, setMistake] = useState<ApiError>()
  const create = api.useMutation('post', '/services/{id}/domains', {
    onSuccess: async (answer) => {
      await queries.invalidateQueries(DOMAINS)
      close()
      if ('id' in answer) added(answer.id)
    },
  })
  const error = mistake ?? create.error
  // With several apps to choose from, the page is chosen later.
  const choices = pageChoices(usePages(apps.length === 1 ? apps[0] : undefined) ?? [])
  const listed = choices.all.length > 2

  const send = (form: FormData) => {
    const { host, problem } = readName(text(form, 'host'))
    if (problem !== undefined) return setMistake(wrong('host', problem))
    const app = apps.length > 1 ? text(form, 'app') : (apps[0]?.id ?? '')
    if (taken(app).some((domain) => domain.host === host)) {
      const at = apps.find(({ id }) => id === app)
      return setMistake(wrong('host', `This ${at ? nounOf(at) : 'app'} already has ${host}.`))
    }
    const target = readTarget(form, host)
    if (target instanceof ApiError) return setMistake(target)
    setMistake(undefined)
    create.mutate({
      params: { path: { id: app } },
      body: {
        host,
        redirect_to: target || null,
        ...(form.has('service') && readPage(text(form, 'service'))),
      },
    })
  }

  return (
    <Window title="Add a domain" close={close}>
      <Form send={send}>
        <Field
          ref={focus}
          label="Domain"
          name="host"
          required
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          placeholder="shop.com"
          hint="One that you own, or *.shop.com for all names below it. The next step shows what to set at your DNS provider."
          error={error}
        />
        {apps.length > 1 && (
          <Select label="App" name="app">
            {apps.map(({ id, name }) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Select>
        )}
        {listed && <PageChoice choices={choices} error={error} />}
        <Target error={error} />
        <Problem error={error} fields={['host', 'redirect_to', ...(listed ? ['service'] : [])]} />
        <Buttons pending={create.isPending} close={close}>
          Add domain
        </Buttons>
      </Form>
    </Window>
  )
}

type ChangeProps = { app: Service; domain: Domain; showParts: () => void; close: () => void }

export function ChangeDomain({ app, domain, showParts, close }: ChangeProps) {
  const queries = useQueryClient()
  const [mistake, setMistake] = useState<ApiError>()
  const change = api.useMutation('patch', '/services/{id}/domains/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`${domain.host} was changed.`, answer)
      await queries.invalidateQueries(DOMAINS)
      close()
    },
  })
  const error = mistake ?? change.error
  const pages = usePages(app)
  const choices = pageChoices(pages ?? [], domain)
  const chosen = choices.now !== BY_SETTINGS || domain.port != null
  const listed = choices.all.length > 2 || chosen

  const send = (form: FormData) => {
    const target = readTarget(form, domain.host)
    if (target instanceof ApiError) return setMistake(target)
    const { headers, problem } = readHeaders(text(form, 'headers'))
    if (problem !== undefined) return setMistake(wrong('headers', problem))
    setMistake(undefined)
    const body = changesOf(domain, {
      path: text(form, 'path'),
      // Without a choice, a page that only its port names stays as it is.
      page:
        !form.has('service') || text(form, 'service') === choices.now
          ? undefined
          : text(form, 'service'),
      port: form.has('port') ? text(form, 'port') : undefined,
      redirect_to: target,
      headers,
      plain_http: form.has('plain_http'),
    })
    if (Object.keys(body).length === 0) return close()
    change.mutate({ params: { path: { id: app.id, item: domain.id } }, body })
  }

  return (
    <Window title={`Change ${domain.host}`} close={close}>
      <Form send={send}>
        <Target now={domain.redirect_to ?? undefined} error={error} />
        <Field
          label="Path"
          name="path"
          defaultValue={domain.path}
          pattern="/.*"
          title="It starts with a /."
          hint="/ means the whole domain."
          error={error}
        />
        {isProject(app) ? (
          listed && <PageChoice choices={choices} error={error} />
        ) : (
          <Field
            label="Port inside"
            name="port"
            type="number"
            min={1}
            max={65535}
            defaultValue={domain.port ?? ''}
            hint="The one that answers this domain. Leave it empty to use the one from the settings."
            error={error}
          />
        )}
        {!domain.redirect_to && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p>
              <span className="font-medium">Other apps at paths</span>
              <span className="block text-muted">
                {domain.parts.length > 0
                  ? domain.parts.map(({ path }) => path).join(', ')
                  : `For one app at ${domain.host} and another at ${domain.host}/api.`}
              </span>
            </p>
            <Button look="plain" onClick={showParts}>
              {domain.parts.length > 0 ? 'Change' : 'Set up'}
            </Button>
          </div>
        )}
        <TextArea
          label="Headers"
          name="headers"
          defaultValue={writeHeaders(domain.headers)}
          hint="Added to every answer. One on each line, such as X-Frame-Options: DENY"
          error={error}
        />
        <Check
          label="Also answer without HTTPS"
          name="plain_http"
          defaultChecked={domain.plain_http}
          hint="Only for old devices that cannot do HTTPS. Others on the way can then read and change what is sent, also passwords. The app must not lead to HTTPS itself."
        />
        <Problem
          error={error}
          fields={[
            'redirect_to',
            'path',
            ...(isProject(app) ? (listed ? ['service'] : []) : ['port']),
            'headers',
          ]}
        />
        <Buttons pending={change.isPending} close={close}>
          Save
        </Buttons>
      </Form>
    </Window>
  )
}

/** Whether visitors see the app or are led to another domain. */
function Target({ now, error }: { now?: string; error: unknown }) {
  const [leads, setLeads] = useState(now !== undefined)
  const name = useId()
  return (
    <>
      <fieldset className="flex flex-col gap-1">
        <legend className="mb-1 font-medium">Visitors of this domain</legend>
        <Check
          type="radio"
          label="see this site"
          name={name}
          checked={!leads}
          onChange={() => setLeads(false)}
        />
        <Check
          type="radio"
          label="are led to another domain"
          name={name}
          checked={leads}
          onChange={() => setLeads(true)}
        />
      </fieldset>
      {leads && (
        <Field
          label="Lead them to"
          name="redirect_to"
          required
          autoCapitalize="none"
          spellCheck={false}
          defaultValue={now}
          hint="The rest of the address stays the same."
          error={error}
        />
      )}
    </>
  )
}

function Form({ send, children }: { send: (form: FormData) => void; children: ReactNode }) {
  return (
    <form
      className="flex flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        send(new FormData(event.currentTarget))
      }}
    >
      {children}
    </form>
  )
}

function Buttons(props: { pending: boolean; close: () => void; children: ReactNode }) {
  return (
    <div className="flex justify-end gap-2">
      <Button look="plain" onClick={props.close}>
        Cancel
      </Button>
      <Button type="submit" disabled={props.pending}>
        {props.children}
      </Button>
    </div>
  )
}
