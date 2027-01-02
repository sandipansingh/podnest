import { useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Confirm, offerUndo } from '../../ui/changes'
import { DOMAINS } from './data'
import type { Domain } from './domain'
import { ChangeDomain } from './DomainForms'
import { SetUpDomain } from './DomainHelp'
import { DomainParts } from './DomainParts'

/** What a person opened from the row of a domain. */
export type Opened = { what: 'set-up' | 'change' | 'switch' | 'remove'; domain: string }

type Props = {
  app: Service
  domain: Domain
  what: Opened['what']
  mayChange: boolean
  close: () => void
}

export function DomainWindow({ app, domain, what, mayChange, close }: Props) {
  const [parts, showParts] = useState(false)
  if (what === 'set-up') {
    return <SetUpDomain app={app} domain={domain} mayChange={mayChange} close={close} />
  }
  if (what === 'change' && parts) return <DomainParts app={app} domain={domain} close={close} />
  if (what === 'change') {
    const open = () => showParts(true)
    return <ChangeDomain app={app} domain={domain} showParts={open} close={close} />
  }
  if (what === 'switch') return <SwitchDomain app={app} domain={domain} close={close} />
  return <RemoveDomain app={app} domain={domain} close={close} />
}

function SwitchDomain({ app, domain, close }: Omit<Props, 'what' | 'mayChange'>) {
  const queries = useQueryClient()
  const off = domain.is_off
  const change = api.useMutation('put', '/services/{id}/domains/{item}/switch', {
    onSuccess: async (answer) => {
      close()
      offerUndo(`${domain.host} is switched ${off ? 'on' : 'off'}.`, answer)
      await queries.invalidateQueries(DOMAINS)
    },
  })
  return (
    <Confirm
      look={off ? 'go' : 'warn'}
      title={`Switch ${domain.host} ${off ? 'on' : 'off'}?`}
      action={off ? 'Switch on' : 'Switch off'}
      pending={change.isPending}
      error={change.error}
      onConfirm={() =>
        change.mutate({
          params: { path: { id: app.id, item: domain.id } },
          body: { is_off: !off },
        })
      }
      close={close}
    >
      <p className="wrap-anywhere">
        {off
          ? `Visitors of ${domain.host} reach ${app.name} again.`
          : `Visitors of ${domain.host} see a page that says it is switched off. Its settings, its certificate and the other addresses of ${app.name} stay.`}
      </p>
    </Confirm>
  )
}

function RemoveDomain({ app, domain, close }: Omit<Props, 'what' | 'mayChange'>) {
  const queries = useQueryClient()
  const made = domain.dns_account?.made ?? []
  const remove = api.useMutation('delete', '/services/{id}/domains/{item}', {
    onSuccess: async (answer) => {
      close()
      offerUndo(`${domain.host} was removed.`, answer)
      await queries.invalidateQueries(DOMAINS)
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Remove ${domain.host}?`}
      action="Remove domain"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: app.id, item: domain.id } } })}
      close={close}
    >
      <p className="wrap-anywhere">
        Visitors of {domain.host} no longer reach {app.name}.{' '}
        {made.length > 0
          ? `Podnest also removes what it created at ${domain.dns_account?.account}: ${made.join(' and ')}. Any other DNS record stays until you delete it there.`
          : 'The DNS record stays at your provider until you delete it there.'}
      </p>
    </Confirm>
  )
}
