import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { SsoConnection, Team } from '../../api/schema'
import { Button, Empty, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus, Select, TextArea } from '../../ui/fields'
import { AskAgain, useAgain } from '../account/again'
import { readAll, useRefresh } from '../projects/data'
import { openLoginPage } from '../sign-in/leave'
import { domainsIn, filledIn } from './connection'
import { Copy, List, Section } from './parts'
import UserSync from './UserSync'

type Kind = SsoConnection['kind']

const KINDS: Record<Kind, string> = { oidc: 'OpenID Connect', saml: 'SAML' }

const useConnections = () =>
  useQuery({
    queryKey: ['get', '/sso-connections', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit: 100, after }
        const { data } = await client.GET('/sso-connections', { params: { query } })
        return data!
      }),
  })

export default function CompanyLogin({ team }: { team: Team }) {
  const can = useCan()
  const me = api.useQuery('get', '/me')
  if (!can('sso.read', { team_id: team.id })) {
    return <Empty>You need the permission to read the company login of this team.</Empty>
  }
  return (
    <Load query={me}>
      {(person) => (
        <AskAgain me={person}>
          <Connections team={team} />
          <OnlyThis team={team} />
          <UserSync team={team} />
        </AskAgain>
      )}
    </Load>
  )
}

/** Whoever picks the provider decides who comes in, so the server wants every right for it. */
const useMayConnect = (team: Team) => {
  const can = useCan()
  return can('*', { team_id: team.id })
}

function Connections({ team }: { team: Team }) {
  const connections = useConnections()
  const refresh = useRefresh()
  const mayConnect = useMayConnect(team)
  const [adding, setAdding] = useState(false)
  // `gcTime` forgets the client secret when this page is closed.
  const create = api.useMutation('post', '/sso-connections', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo('The company login was added.', answer)
      await refresh()
      setAdding(false)
    },
  })
  return (
    <Section
      title="Company login"
      actions={
        mayConnect &&
        !adding && (
          <Button look="plain" onClick={() => setAdding(true)}>
            Add company login
          </Button>
        )
      }
    >
      <p className="text-muted">
        People of this team sign in with their account at Okta, Microsoft Entra ID, Google
        Workspace, Keycloak or another provider.
      </p>
      {adding && (
        <NewConnection
          team={team}
          pending={create.isPending}
          error={create.error}
          send={(body) => create.mutate({ body })}
          close={() => {
            create.reset()
            setAdding(false)
          }}
        />
      )}
      <Load query={connections}>
        {(items) => {
          const here = items.filter((one) => one.team_id === team.id)
          if (here.length === 0) return <Empty>There is no company login yet.</Empty>
          return (
            <List>
              {here.map((connection) => (
                <li key={connection.id} className="px-4 py-3">
                  <Connection connection={connection} team={team} />
                </li>
              ))}
            </List>
          )
        }}
      </Load>
    </Section>
  )
}

type NewBody = {
  team_id: string
  kind: Kind
  name: string
  domains: string[]
  settings: Record<string, string>
}

function NewConnection(props: {
  team: Team
  pending: boolean
  error: unknown
  send: (body: NewBody) => void
  close: () => void
}) {
  const [kind, setKind] = useState<Kind>('oidc')
  return (
    <form
      className="flex max-w-xl flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        props.send({
          team_id: props.team.id,
          kind,
          name: String(form.get('name')),
          domains: domainsIn(String(form.get('domains'))),
          settings: filledIn(form, kind, {}),
        })
      }}
    >
      <Select
        label="Kind"
        value={kind}
        onChange={(event) => setKind(event.target.value as Kind)}
        hint="Choose OpenID Connect if your provider offers both."
      >
        <option value="oidc">{KINDS.oidc}</option>
        <option value="saml">{KINDS.saml}</option>
      </Select>
      <Basics error={props.error} />
      {kind === 'oidc' ? (
        <OidcFields error={props.error} />
      ) : (
        <p className="text-muted">
          After this, you get the addresses for your provider, and can add its metadata.
        </p>
      )}
      <Buttons {...props} action="Add company login" />
    </form>
  )
}

function Buttons(props: { action: string; pending: boolean; error: unknown; close: () => void }) {
  return (
    <>
      <Problem error={props.error} fields={FIELDS} />
      <div className="flex gap-2">
        <Button type="submit" disabled={props.pending}>
          {props.action}
        </Button>
        <Button look="plain" onClick={props.close}>
          Cancel
        </Button>
      </div>
    </>
  )
}

const FIELDS = [
  'name',
  'domains',
  'issuer',
  'client_id',
  'client_secret',
  'metadata',
  'idp_issuer',
  'idp_sign_in_url',
  'idp_certificates',
]

function Basics({ connection, error }: { connection?: SsoConnection; error: unknown }) {
  return (
    <>
      <Field
        ref={focus}
        label="Name"
        name="name"
        hint="People see it when they sign in, such as Acme."
        required
        defaultValue={connection?.name}
        error={error}
      />
      <Field
        label="Email domains"
        name="domains"
        hint="The part after the @, such as acme.com. Put commas between several."
        required
        defaultValue={connection?.domains.join(', ')}
        error={error}
      />
    </>
  )
}

function OidcFields({ connection, error }: { connection?: SsoConnection; error: unknown }) {
  const { settings } = connection ?? { settings: {} as Record<string, string> }
  return (
    <>
      <Field
        label="Issuer"
        name="issuer"
        type="url"
        hint="The address of your provider, such as https://acme.okta.com."
        required
        defaultValue={settings.issuer}
        error={error}
      />
      <Field
        label="Client ID"
        name="client_id"
        autoComplete="off"
        required
        defaultValue={settings.client_id}
        error={error}
      />
      <Field
        label="Client secret"
        name="client_secret"
        type="password"
        autoComplete="new-password"
        required={!connection}
        hint={
          connection && 'It is saved. Leave this empty to keep it, unless the issuer is a new one.'
        }
        error={error}
      />
    </>
  )
}

function SamlFields({ connection, error }: { connection: SsoConnection; error: unknown }) {
  const { settings } = connection
  return (
    <>
      <TextArea
        label="Metadata of the provider"
        name="metadata"
        hint="Paste the whole XML. It fills in the three fields below."
        error={error}
      />
      <Field
        label="Entity ID of the provider"
        name="idp_issuer"
        defaultValue={settings.idp_issuer}
        error={error}
      />
      <Field
        label="Sign-in address"
        name="idp_sign_in_url"
        defaultValue={settings.idp_sign_in_url}
        error={error}
      />
      <TextArea
        label="Certificates"
        name="idp_certificates"
        defaultValue={settings.idp_certificates}
        error={error}
      />
    </>
  )
}

function Connection({ connection, team }: { connection: SsoConnection; team: Team }) {
  const [open, setOpen] = useState<'change' | 'off' | 'delete'>()
  const refresh = useRefresh()
  const can = useCan()
  const mayConnect = useMayConnect(team)
  const { id, name, kind, enabled, ready } = connection
  const params = { path: { id } }
  const close = () => {
    change.reset()
    remove.reset()
    setOpen(undefined)
  }
  const done = (text: string) => async (answer: unknown) => {
    offerUndo(text, answer)
    await refresh()
    setOpen(undefined)
  }
  const change = api.useMutation('patch', '/sso-connections/{id}', {
    gcTime: 0,
    onSuccess: done(`The company login ${name} was changed.`),
  })
  const remove = api.useMutation('delete', '/sso-connections/{id}', {
    onSuccess: done(`The company login ${name} was deleted.`),
  })
  const again = useAgain()
  const link = useMutation({
    mutationFn: async () => {
      const init = { params: { path: { connection: id } } }
      return (await again(() => client.POST('/sso/{connection}/link', init))).data!
    },
    onSuccess: ({ url }) => openLoginPage(url),
  })

  if (open === 'change') {
    return (
      <form
        className="flex max-w-xl flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const settings = filledIn(form, kind, connection.settings)
          change.mutate({
            params,
            body: {
              name: String(form.get('name')),
              domains: domainsIn(String(form.get('domains'))),
              ...(Object.keys(settings).length > 0 && { settings }),
            },
          })
        }}
      >
        <Basics connection={connection} error={change.error} />
        {kind === 'oidc' ? (
          <OidcFields connection={connection} error={change.error} />
        ) : (
          <SamlFields connection={connection} error={change.error} />
        )}
        <p className="text-muted">
          With another issuer or certificate, people who connected their account to more than one
          team have to connect it again.
        </p>
        <Buttons
          action="Save company login"
          pending={change.isPending}
          error={change.error}
          close={close}
        />
      </form>
    )
  }
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="min-w-0 flex-1 basis-60">
          <h3 className="font-medium break-words">{name}</h3>
          <p className="break-words text-muted">
            {KINDS[kind]} for {connection.domains.join(', ')}
          </p>
          <State enabled={enabled} ready={ready} />
        </div>
        {enabled && ready && (
          <Button
            look="plain"
            aria-label={`Connect my account to ${name}`}
            disabled={link.isPending}
            onClick={() => link.mutate()}
          >
            Connect my account
          </Button>
        )}
        {mayConnect && (
          <>
            <Button look="plain" aria-label={`Change ${name}`} onClick={() => setOpen('change')}>
              Change
            </Button>
            <Button
              look="plain"
              aria-label={`Switch ${name} ${enabled ? 'off' : 'on'}`}
              disabled={change.isPending}
              onClick={() =>
                enabled ? setOpen('off') : change.mutate({ params, body: { enabled: true } })
              }
            >
              Switch {enabled ? 'off' : 'on'}
            </Button>
          </>
        )}
        {can('sso.delete', { team_id: team.id }) && (
          <Button look="plain" aria-label={`Delete ${name}`} onClick={() => setOpen('delete')}>
            Delete
          </Button>
        )}
      </div>
      <Problem error={link.error ?? (open ? undefined : change.error)} />
      {mayConnect && <Addresses connection={connection} />}
      {open === 'off' && (
        <Confirm
          title={`Switch the company login ${name} off?`}
          action="Switch off"
          pending={change.isPending}
          error={change.error}
          onConfirm={() => change.mutate({ params, body: { enabled: false } })}
          close={close}
        >
          <p>Nobody can sign in with it until it is on again.</p>
        </Confirm>
      )}
      {open === 'delete' && (
        <Confirm
          title={`Delete the company login ${name}?`}
          action="Delete company login"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p>Nobody can sign in with it any more.</p>
        </Confirm>
      )}
    </div>
  )
}

function State({ enabled, ready }: { enabled: boolean; ready: boolean }) {
  if (!enabled) return <p className="text-asleep">Off</p>
  if (!ready) return <p className="text-building">Needs the metadata of your provider</p>
  return <p className="text-live">On</p>
}

function Addresses({ connection }: { connection: SsoConnection }) {
  if (!connection.callback_url) {
    return (
      <p className="text-muted">
        Podnest needs its own domain before people can sign in with this.
      </p>
    )
  }
  return (
    <details open={!connection.ready}>
      <summary className="cursor-pointer text-muted">Addresses for your provider</summary>
      <div className="mt-3 flex max-w-xl flex-col gap-3">
        <Copy
          label={connection.kind === 'saml' ? 'Answer address (ACS)' : 'Redirect address'}
          text={connection.callback_url}
        />
        {connection.metadata_url && (
          <Copy label="Metadata and entity ID" text={connection.metadata_url} />
        )}
      </div>
    </details>
  )
}

function OnlyThis({ team }: { team: Team }) {
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const can = useCan()
  const change = api.useMutation('patch', '/teams/{id}', {
    onSuccess: async (answer) => {
      offerUndo('The sign-in rule of the team was changed.', answer)
      await refresh()
      setAsking(false)
    },
  })
  const place = { team_id: team.id }
  const strict = team.require_sso
  const save = () =>
    change.mutate({ params: { path: { id: team.id } }, body: { require_sso: !strict } })
  return (
    <Section title="Company login only">
      <p className="text-muted">
        {strict
          ? 'People of this team must use the company login. Owners can still sign in another way.'
          : 'People of this team can also sign in with a password or a passkey.'}
      </p>
      {can('teams.update', place) && can('sso.update', place) && (
        <Button look="plain" className="self-start" onClick={() => setAsking(true)}>
          {strict ? 'Allow other ways to sign in' : 'Allow only company login'}
        </Button>
      )}
      {asking && (
        <Confirm
          title={
            strict
              ? `Allow other ways to sign in to ${team.name}?`
              : `Allow only company login for ${team.name}?`
          }
          action={strict ? 'Allow other ways' : 'Allow only company login'}
          pending={change.isPending}
          error={change.error}
          onConfirm={save}
          close={() => {
            change.reset()
            setAsking(false)
          }}
        >
          <p>
            {strict
              ? 'A password or a passkey is then enough to sign in.'
              : 'Try the company login yourself first. Only Owners of the whole team can then still sign in another way.'}
          </p>
        </Confirm>
      )}
    </Section>
  )
}
