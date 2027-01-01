import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { SsoConnection, Team } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { BarActions } from '../../ui/Trail'
import { AskAgain, useAgain } from '../account/again'
import { readAll, useRefresh } from '../projects/data'
import { openLoginPage } from '../sign-in/leave'
import { domainsIn, filledIn } from './connection'
import { useRoles } from './data'
import { Copy, FormWindow, Section } from './parts'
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
      about="People of this team sign in with their account at Okta, Microsoft Entra ID, Google Workspace, Keycloak or another provider."
    >
      {mayConnect && (
        <BarActions>
          <Button onClick={() => setAdding(true)}>Add company login</Button>
        </BarActions>
      )}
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
          return here.map((connection) => (
            <Connection key={connection.id} connection={connection} team={team} />
          ))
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
    <FormWindow
      title="Add company login"
      action="Add company login"
      wide
      pending={props.pending}
      error={props.error}
      fields={FIELDS}
      close={props.close}
      send={(form) =>
        props.send({
          team_id: props.team.id,
          kind,
          name: String(form.get('name')),
          domains: domainsIn(String(form.get('domains'))),
          settings: filledIn(form, kind, {}),
        })
      }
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
    </FormWindow>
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
  'join_role_id',
  'on_sign_in_page',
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
  const roles = useRoles(team.id)
  const role = roles.data?.find((one) => one.id === connection.join_role_id)
  const again = useAgain()
  const link = useMutation({
    mutationFn: async () => {
      const init = { params: { path: { connection: id } } }
      return (await again(() => client.POST('/sso/{connection}/link', init))).data!
    },
    onSuccess: ({ url }) => openLoginPage(url),
  })

  return (
    <Panel>
      <div className="flex flex-col gap-5">
        <div className="flex flex-wrap items-center gap-3">
          <Tile name={name} />
          <div className="mr-auto min-w-0">
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <h3 className="text-base font-semibold wrap-anywhere">{name}</h3>
              <State enabled={enabled} ready={ready} />
            </div>
            <p className="text-muted wrap-anywhere">
              {KINDS[kind]} for {connection.domains.join(', ')}
            </p>
            {connection.on_sign_in_page && (
              <p className="text-muted">Everybody sees it on the sign-in page</p>
            )}
            {connection.join_role_id && roles.data && (
              <p className="text-muted wrap-anywhere">
                New people join as {role?.name ?? 'a role that is gone, so nobody can'}
              </p>
            )}
          </div>
          <div className="flex flex-wrap gap-2">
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
                <Button
                  look="plain"
                  aria-label={`Change ${name}`}
                  onClick={() => setOpen('change')}
                >
                  Change
                </Button>
                <Button
                  look={enabled ? 'warn-soft' : 'go-soft'}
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
              <Button
                look="danger-soft"
                aria-label={`Delete ${name}`}
                onClick={() => setOpen('delete')}
              >
                Delete
              </Button>
            )}
          </div>
        </div>
        <Problem error={link.error ?? (open ? undefined : change.error)} />
        {mayConnect && <Addresses connection={connection} />}
      </div>
      {open === 'change' && (
        <FormWindow
          title={`Change the company login ${name}`}
          action="Save company login"
          wide
          pending={change.isPending}
          error={change.error}
          fields={FIELDS}
          close={close}
          send={(form) => {
            const settings = filledIn(form, kind, connection.settings)
            change.mutate({
              params,
              body: {
                name: String(form.get('name')),
                domains: domainsIn(String(form.get('domains'))),
                // The field is missing until the roles are there.
                join_role_id: form.get('join_role_id')?.toString(),
                ...(connection.on_sign_in_page != null && {
                  on_sign_in_page: form.has('on_sign_in_page'),
                }),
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
          {roles.data && (
            <Select
              label="People who are new here"
              name="join_role_id"
              defaultValue={role?.id ?? ''}
              hint="Everybody whom your provider lets in with an email of these domains can join. Only add domains that belong to you."
              error={change.error}
            >
              <option value="">Need an invite</option>
              {roles.data
                .filter((one) => !one.permissions.some((given) => /^\*(\.\*)?$/.test(given)))
                .map((one) => (
                  <option key={one.id} value={one.id}>
                    Join as {one.name}
                  </option>
                ))}
            </Select>
          )}
          {connection.on_sign_in_page != null && (
            <Check
              name="on_sign_in_page"
              label="Show it on the sign-in page"
              hint="Everybody who opens the sign-in page sees its name, and signs in without typing an email first."
              defaultChecked={connection.on_sign_in_page}
            />
          )}
          <p className="text-muted">
            With another issuer or certificate, people who connected their account to more than one
            team have to connect it again.
          </p>
        </FormWindow>
      )}
      {open === 'off' && (
        <Confirm
          look="warn"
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
          look="danger"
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
    </Panel>
  )
}

function State({ enabled, ready }: { enabled: boolean; ready: boolean }) {
  if (!enabled) return <Status look="asleep">Off</Status>
  if (!ready) return <Status look="building">Needs the metadata of your provider</Status>
  return <Status look="live">On</Status>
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
    <details open={!connection.ready} className="border-t border-line pt-4">
      <summary className="cursor-pointer text-muted hover:text-text">
        Addresses for your provider
      </summary>
      <div className="mt-4 grid gap-4 xl:grid-cols-2">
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
      <List>
        <Row
          title={<Status look={strict ? 'live' : 'asleep'}>{strict ? 'On' : 'Off'}</Status>}
          about={
            <p className="mt-2">
              {strict
                ? 'People of this team must use the company login. Owners can still sign in another way.'
                : 'People of this team can also sign in with a password or a passkey.'}
            </p>
          }
        >
          {can('teams.update', place) && can('sso.update', place) && (
            <Button look="warn-soft" onClick={() => setAsking(true)}>
              {strict ? 'Allow other ways to sign in' : 'Allow only company login'}
            </Button>
          )}
        </Row>
      </List>
      {asking && (
        <Confirm
          look="warn"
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
