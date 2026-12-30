import { useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useId, useState } from 'react'
import { ApiError, api } from '../../api/client'
import { Button, Field, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { changesOf, type Domain, readHeaders, writeHeaders } from './domain'
import { readHost } from './host'

const text = (form: FormData, name: string) => String(form.get(name) ?? '').trim()
const wrong = (field: string, message: string) => new ApiError('invalid', message, field)

/** The domain to lead visitors to, or an error for the field. Empty if there is none. */
function readTarget(form: FormData, own: string): string | ApiError {
  if (!form.has('redirect_to')) return ''
  const { host, problem } = readHost(text(form, 'redirect_to'))
  if (problem !== undefined) return wrong('redirect_to', problem)
  return host === own ? wrong('redirect_to', 'It cannot lead to itself.') : host
}

type AddProps = { serviceId: string; taken: Domain[]; close: () => void }

export function AddDomain({ serviceId, taken, close }: AddProps) {
  const queries = useQueryClient()
  const [mistake, setMistake] = useState<ApiError>()
  const create = api.useMutation('post', '/services/{id}/domains', {
    onSuccess: async () => {
      await queries.invalidateQueries({ queryKey: ['get', '/services/{id}/domains'] })
      close()
    },
  })
  const error = mistake ?? create.error

  const send = (form: FormData) => {
    const { host, problem } = readHost(text(form, 'host'))
    if (problem !== undefined) return setMistake(wrong('host', problem))
    if (taken.some((domain) => domain.host === host)) {
      return setMistake(wrong('host', `This app already has ${host}.`))
    }
    const target = readTarget(form, host)
    if (target instanceof ApiError) return setMistake(target)
    setMistake(undefined)
    create.mutate({
      params: { path: { id: serviceId } },
      body: { host, redirect_to: target || null },
    })
  }

  return (
    <Form send={send}>
      <Field
        label="Domain"
        name="host"
        required
        autoCapitalize="none"
        autoCorrect="off"
        spellCheck={false}
        placeholder="shop.com"
        hint="One that you own. The next step shows what to set at your DNS provider."
        error={error}
      />
      <Target error={error} />
      <Problem error={error} fields={['host', 'redirect_to']} />
      <Buttons pending={create.isPending} close={close}>
        Add domain
      </Buttons>
    </Form>
  )
}

type ChangeProps = { serviceId: string; domain: Domain; close: () => void }

export function ChangeDomain({ serviceId, domain, close }: ChangeProps) {
  const queries = useQueryClient()
  const headersId = useId()
  const [mistake, setMistake] = useState<ApiError>()
  const change = api.useMutation('patch', '/services/{id}/domains/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`${domain.host} was changed.`, answer)
      await queries.invalidateQueries({ queryKey: ['get', '/services/{id}/domains'] })
      close()
    },
  })
  const error = mistake ?? change.error
  const headersProblem =
    error instanceof ApiError && error.field === 'headers' ? error.message : undefined

  const send = (form: FormData) => {
    const target = readTarget(form, domain.host)
    if (target instanceof ApiError) return setMistake(target)
    const { headers, problem } = readHeaders(text(form, 'headers'))
    if (problem !== undefined) return setMistake(wrong('headers', problem))
    setMistake(undefined)
    const body = changesOf(domain, {
      path: text(form, 'path'),
      port: text(form, 'port'),
      redirect_to: target,
      headers,
    })
    if (Object.keys(body).length === 0) return close()
    change.mutate({ params: { path: { id: serviceId, item: domain.id } }, body })
  }

  return (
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
      <Field
        label="Port of the app"
        name="port"
        type="number"
        min={1}
        max={65535}
        defaultValue={domain.port ?? ''}
        hint="Leave it empty to use the port from the app's settings."
        error={error}
      />
      <div className="flex flex-col gap-1">
        <label htmlFor={headersId}>Headers</label>
        <textarea
          id={headersId}
          name="headers"
          rows={4}
          spellCheck={false}
          defaultValue={writeHeaders(domain.headers)}
          aria-invalid={headersProblem !== undefined}
          aria-describedby={`${headersId}-note`}
          className="rounded-sm border border-line-strong bg-panel px-3 py-1.5 font-mono"
        />
        <p id={`${headersId}-note`} className={headersProblem ? 'text-failed' : 'text-muted'}>
          {headersProblem ??
            'Added to every answer. One on each line, such as X-Frame-Options: DENY'}
        </p>
      </div>
      <Problem error={error} fields={['redirect_to', 'path', 'port', 'headers']} />
      <Buttons pending={change.isPending} close={close}>
        Save
      </Buttons>
    </Form>
  )
}

/** Whether visitors see the app or are led to another domain. */
function Target({ now, error }: { now?: string; error: unknown }) {
  const [leads, setLeads] = useState(now !== undefined)
  const name = useId()
  return (
    <>
      <fieldset className="flex flex-col gap-1">
        <legend className="mb-1">Visitors of this domain</legend>
        <label className="flex items-center gap-2">
          <input type="radio" name={name} checked={!leads} onChange={() => setLeads(false)} />
          see this app
        </label>
        <label className="flex items-center gap-2">
          <input type="radio" name={name} checked={leads} onChange={() => setLeads(true)} />
          are led to another domain
        </label>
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
      className="flex max-w-md flex-col gap-4"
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
    <div className="flex gap-2">
      <Button type="submit" disabled={props.pending}>
        {props.children}
      </Button>
      <Button look="plain" onClick={props.close}>
        Cancel
      </Button>
    </div>
  )
}
