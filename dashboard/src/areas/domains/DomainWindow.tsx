import { useQueryClient } from '@tanstack/react-query'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Confirm, offerUndo } from '../../ui/changes'
import { DOMAINS } from './data'
import type { Domain } from './domain'
import { ChangeDomain } from './DomainForms'
import { SetUpDomain } from './DomainHelp'

/** What a person opened from the row of a domain. */
export type Opened = { what: 'set-up' | 'change' | 'remove'; domain: string }

type Props = {
  app: Service
  domain: Domain
  what: Opened['what']
  mayChange: boolean
  close: () => void
}

export function DomainWindow({ app, domain, what, mayChange, close }: Props) {
  if (what === 'set-up') {
    return <SetUpDomain app={app} domain={domain} mayChange={mayChange} close={close} />
  }
  if (what === 'change') return <ChangeDomain serviceId={app.id} domain={domain} close={close} />
  return <RemoveDomain app={app} domain={domain} close={close} />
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
