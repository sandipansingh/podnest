import { KeyRound } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service, ShownDeployKey } from '../../api/schema'
import { Button, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Copy } from '../../ui/Copy'
import { useRefresh } from '../projects/data'
import { nounOf } from '../projects/noun'
import { isOverSsh } from '../projects/source'
import { When } from '../teams/parts'
import { keyPageOf } from './host'

type Props = { service: Service; project: Project }

/** Under the address of a new app or Compose project, if it starts with `git@` or `ssh://`. */
export function KeyComesNext() {
  return (
    <output className="flex items-start gap-3 rounded-md border border-line bg-raised px-4 py-3">
      <KeyRound size={16} className="mt-0.5 shrink-0 text-muted" />
      <span>
        <span className="block font-medium">This address needs a deploy key</span>
        <span className="block text-muted">
          Podnest makes one and shows you what to add at your Git host. For a public repository, use
          its https:// address instead.
        </span>
      </span>
    </output>
  )
}

/** The SSH key with which one app or Compose project reads its private repository. */
export function DeployKey({ service, project }: Props) {
  const ssh = isOverSsh(service.source)
  const query = api.useQuery(
    'get',
    '/services/{id}/deploy-key',
    { params: { path: { id: service.id } } },
    { enabled: service.source?.kind === 'git' },
  )
  // One that is left from an earlier address can still be removed.
  if (!ssh && !query.data?.key) return null
  return (
    <Section
      title="Deploy key"
      about={`With it, Podnest reads the private repository of this ${nounOf(service)} over SSH.`}
    >
      <Load query={query}>
        {({ key, cannot }) =>
          key ? (
            <Key service={service} project={project} saved={key} />
          ) : (
            <Panel>
              {cannot ? (
                <p className="text-muted">{cannot}</p>
              ) : (
                <Make service={service} project={project} />
              )}
            </Panel>
          )
        }
      </Load>
    </Section>
  )
}

function useMayEdit({ service, project }: Props) {
  return useCan()('services.update', { ...service, team_id: project.team_id })
}

function Make(props: Props) {
  const { service } = props
  const mayEdit = useMayEdit(props)
  const refresh = useRefresh()
  const make = api.useMutation('post', '/services/{id}/deploy-key', { onSuccess: () => refresh() })
  return (
    <div className="flex flex-col items-start gap-4">
      <p className="text-muted">
        There is no key yet, so Podnest cannot read the repository. It makes one only for this{' '}
        {nounOf(service)}, and you add it at your Git host.
      </p>
      <Problem error={make.error} />
      {mayEdit && (
        <Button
          look="plain"
          disabled={make.isPending}
          onClick={() => make.mutate({ params: { path: { id: service.id } } })}
        >
          <KeyRound size={16} />
          Make a deploy key
        </Button>
      )}
    </div>
  )
}

function Key(props: Props & { saved: ShownDeployKey }) {
  const { service, saved } = props
  const params = { path: { id: service.id } }
  const mayEdit = useMayEdit(props)
  const [asking, setAsking] = useState<'remove' | 'server'>()
  const refresh = useRefresh()
  const close = () => {
    remove.reset()
    forget.reset()
    setAsking(undefined)
  }
  const remove = api.useMutation('delete', '/services/{id}/deploy-key', {
    onSuccess: async (answer) => {
      offerUndo('The deploy key was removed. Remove it at the Git host too.', answer)
      await refresh()
    },
  })
  const forget = api.useMutation('post', '/services/{id}/deploy-key/forget-server', {
    onSuccess: async () => {
      close()
      await refresh()
    },
  })
  const page = keyPageOf(saved.repo)
  return (
    <Panel>
      <div className="flex flex-col gap-5">
        {saved.fits ? (
          <div className="flex flex-col gap-3">
            <p>
              Add this key at your Git host, in the settings of the repository under{' '}
              {page ? (
                <a href={page} target="_blank" rel="noreferrer" className="underline">
                  Deploy keys
                </a>
              ) : (
                'Deploy keys or Access keys'
              )}
              . It only has to read. Then press Deploy.
            </p>
            <Copy text={saved.public_key} label="the public key" />
          </div>
        ) : (
          <p className="text-building">
            This key is for another address than the one that is saved now, so it is not used.
            Remove it, and make a new one if you need it.
          </p>
        )}
        <dl className="grid gap-x-6 gap-y-3 md:grid-cols-[auto_minmax(0,1fr)]">
          <dt className="text-muted">Only for</dt>
          <dd className="font-mono text-[13px] wrap-anywhere max-md:-mt-3">{saved.repo}</dd>
          <dt className="text-muted">Fingerprint</dt>
          <dd className="font-mono text-[13px] wrap-anywhere max-md:-mt-3">{saved.fingerprint}</dd>
          <dt className="text-muted">Key of the Git server</dt>
          <dd className="wrap-anywhere max-md:-mt-3">
            {saved.server_fingerprint ? (
              <span className="font-mono text-[13px]">{saved.server_fingerprint}</span>
            ) : (
              'Podnest remembers it at the first deploy, and then accepts no other one.'
            )}
          </dd>
          <dt className="text-muted">Made</dt>
          <dd className="max-md:-mt-3">
            <When at={saved.made_at} />
          </dd>
        </dl>
        {mayEdit && (
          <div className="flex flex-wrap gap-2">
            {saved.server_fingerprint && (
              <Button look="plain" onClick={() => setAsking('server')}>
                Accept a new server key
              </Button>
            )}
            <Button look="danger-soft" onClick={() => setAsking('remove')}>
              Remove deploy key
            </Button>
          </div>
        )}
      </div>
      {asking === 'remove' && (
        <Confirm
          look="danger"
          title="Remove the deploy key?"
          action="Remove deploy key"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p>
            {saved.fits && 'The next deploy cannot read the repository. What runs now goes on. '}
            Remove the key at the Git host too.
          </p>
        </Confirm>
      )}
      {asking === 'server' && (
        <Confirm
          look="warn"
          title="Accept a new key of the Git server?"
          action="Accept the next key"
          pending={forget.isPending}
          error={forget.error}
          onConfirm={() => forget.mutate({ params })}
          close={close}
        >
          <p>
            Do this only if you know why the key changed, for example because the server was set up
            again. Otherwise somebody may be between it and Podnest, and could send you other code.
            The next deploy remembers the key that it meets.
          </p>
        </Confirm>
      )}
    </Panel>
  )
}
