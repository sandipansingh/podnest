import type { Connection } from '../../api/schema'
import { Copy } from '../../ui/Copy'
import { CreateWebhook } from './CreateWebhook'
import { makesWebhooks, webhookOf } from './form'

type Props = { connection: Pick<Connection, 'id' | 'kind' | 'provider'>; hasSecret: boolean }

/** Where a Git host sends its messages about pushes. GitHub gets it from Podnest by itself. */
export function WebhookAddress({ connection, hasSecret }: Props) {
  const address = webhookOf(connection, window.location.origin)
  if (!address) return null
  return (
    <div className="flex flex-col gap-2">
      <p className="font-medium">Webhook address</p>
      <Copy text={address} label="webhook address" />
      <p className="text-muted">
        {hasSecret
          ? 'Add it to the webhooks of the repository at your Git host, with the same secret as here. Then a push can deploy.'
          : 'To deploy on a push, save a secret here first. Then add this address and the same secret to the webhooks of the repository at your Git host.'}
      </p>
      {makesWebhooks(connection) && <CreateWebhook connection={connection} />}
    </div>
  )
}
