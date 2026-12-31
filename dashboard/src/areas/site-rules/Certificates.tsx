import { useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { Certificate, Project, Service } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus, Select, TextArea } from '../../ui/fields'
import { readAll, useRefresh } from '../projects/data'
import { covers, endOf } from './certificates'
import { read, Section } from './parts'

type Place = { app: Service; project: Project }

/** Certificates that people bring. They belong to the team, and each domain chooses one. */
export function Certificates({ app, project }: Place) {
  const can = useCan()
  const [adding, setAdding] = useState(false)
  const { team_id } = project
  const certificates = useQuery({
    queryKey: ['get', '/certificates', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/certificates', {
          params: { query: { limit: 100, after } },
        })
        return data!
      }),
  })
  const may = (verb: string) => can(`domains.${verb}`, { team_id })
  return (
    <Section
      title="Own certificates"
      about="Podnest gets a certificate for every domain by itself. Add your own only if you need a certain one, for example from your company."
    >
      <Load query={certificates}>
        {(all) => {
          const own = all.filter((one) => one.team_id === team_id)
          return (
            <>
              {own.length > 0 && <Domains app={app} project={project} own={own} />}
              <ul className="flex flex-col gap-4">
                {own.map((one) => (
                  <Row
                    key={one.id}
                    certificate={one}
                    mayReplace={may('update')}
                    mayRemove={may('delete')}
                  />
                ))}
              </ul>
              {may('create') &&
                (adding ? (
                  <Add team_id={team_id} close={() => setAdding(false)} />
                ) : (
                  <Button look="plain" className="self-start" onClick={() => setAdding(true)}>
                    Add certificate
                  </Button>
                ))}
            </>
          )
        }}
      </Load>
    </Section>
  )
}

/** Which certificate each domain of the app uses. */
function Domains({ app, project, own }: Place & { own: Certificate[] }) {
  const can = useCan()
  const refresh = useRefresh()
  const params = { path: { id: app.id }, query: { limit: 100 } }
  const domains = api.useQuery('get', '/services/{id}/domains', { params })
  const choose = api.useMutation('patch', '/services/{id}/domains/{item}', {
    onSuccess: async (answer) => {
      offerUndo('Saved. It takes a few seconds until visitors notice.', answer)
      await refresh()
    },
  })
  const place = {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  }
  return (
    <Load query={domains}>
      {({ items }) => (
        <>
          {items.map((domain) => (
            <Select
              key={domain.id}
              label={`Certificate of ${domain.host}`}
              disabled={!can('domains.update', place) || choose.isPending}
              value={domain.certificate_id ?? ''}
              onChange={(event) =>
                choose.mutate({
                  params: { path: { id: app.id, item: domain.id } },
                  body: { certificate_id: event.target.value || null },
                })
              }
            >
              <option value="">From Podnest</option>
              {own
                .filter((one) => covers(one.domains, domain.host))
                .map((one) => (
                  <option key={one.id} value={one.id}>
                    {one.name}
                  </option>
                ))}
            </Select>
          ))}
          <Problem error={choose.error} />
        </>
      )}
    </Load>
  )
}

function Row(props: { certificate: Certificate; mayReplace: boolean; mayRemove: boolean }) {
  const { id, name, domains, expires_at, used } = props.certificate
  const [open, setOpen] = useState<'replace' | 'remove'>()
  const refresh = useRefresh()
  const params = { path: { id } }
  const replace = api.useMutation('patch', '/certificates/{id}', {
    onSuccess: async (answer) => {
      setOpen(undefined)
      offerUndo(`Replaced ${name}.`, answer)
      await refresh()
    },
  })
  const remove = api.useMutation('delete', '/certificates/{id}', {
    onSuccess: async (answer) => {
      setOpen(undefined)
      offerUndo(`Removed ${name}.`, answer)
      await refresh()
    },
  })
  const close = () => {
    replace.reset()
    remove.reset()
    setOpen(undefined)
  }
  return (
    <li className="flex flex-col gap-2">
      <p className="font-medium">{name}</p>
      <p className="break-words text-muted">
        For {domains.join(', ')}. {endOf(expires_at)}.
      </p>
      {!open && (
        <div className="flex gap-2">
          {props.mayReplace && (
            <Button look="plain" aria-label={`Replace ${name}`} onClick={() => setOpen('replace')}>
              Replace
            </Button>
          )}
          {props.mayRemove && !used && (
            <Button
              look="danger-soft"
              aria-label={`Remove ${name}`}
              onClick={() => setOpen('remove')}
            >
              Remove
            </Button>
          )}
        </div>
      )}
      {open === 'replace' && (
        <form
          className="flex flex-col gap-4"
          onSubmit={(event) => {
            const value = read(event)
            replace.mutate({ params, body: { chain: value('chain'), key: value('key') } })
          }}
        >
          <Files error={replace.error} first />
          <Problem error={replace.error} fields={['chain', 'key']} />
          <Buttons action="Replace certificate" pending={replace.isPending} close={close} />
        </form>
      )}
      {open === 'remove' && (
        <Confirm
          look="danger"
          title={`Remove ${name}?`}
          action="Remove certificate"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p>No domain uses it.</p>
        </Confirm>
      )}
    </li>
  )
}

function Add({ team_id, close }: { team_id: string; close: () => void }) {
  const refresh = useRefresh()
  const add = api.useMutation('post', '/certificates', {
    onSuccess: async (answer) => {
      close()
      offerUndo('Added. Now choose it for a domain.', answer)
      await refresh()
    },
  })
  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(event) => {
        const value = read(event)
        const [name, chain, key] = [value('name'), value('chain'), value('key')]
        add.mutate({ body: { team_id, name, chain, key } })
      }}
    >
      <Field ref={focus} label="Name of the certificate" name="name" required error={add.error} />
      <Files error={add.error} />
      <Problem error={add.error} fields={['name', 'chain', 'key']} />
      <Buttons action="Save certificate" pending={add.isPending} close={close} />
    </form>
  )
}

function Files({ error, first }: { error: unknown; first?: boolean }) {
  return (
    <>
      <TextArea
        ref={first ? focus : undefined}
        label="Certificate"
        name="chain"
        required
        placeholder="-----BEGIN CERTIFICATE-----"
        hint="First the one of your domain, then those of who signed it. Often called fullchain.pem."
        error={error}
      />
      <TextArea
        label="Private key"
        name="key"
        required
        placeholder="-----BEGIN PRIVATE KEY-----"
        hint="Podnest encrypts it and never shows it again."
        error={error}
      />
    </>
  )
}

function Buttons(props: { action: string; pending: boolean; close: () => void }) {
  return (
    <div className="flex gap-2">
      <Button type="submit" disabled={props.pending}>
        {props.action}
      </Button>
      <Button look="plain" onClick={props.close}>
        Cancel
      </Button>
    </div>
  )
}
