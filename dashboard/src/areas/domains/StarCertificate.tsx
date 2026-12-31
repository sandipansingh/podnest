import { useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, buttonLook, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { DOMAINS } from './data'
import type { Domain } from './domain'

const ROUTE = '/services/{id}/domains/{item}/certificate'

type Props = { app: Service; domain: Domain; mayChange: boolean }

/** The certificate of `*.shop.com`. Podnest uses a DNS account for it only after a click. */
export function StarCertificate({ app, domain, mayChange }: Props) {
  const queries = useQueryClient()
  const [stopping, setStopping] = useState(false)
  const params = { path: { id: app.id, item: domain.id } }
  const done = () => queries.invalidateQueries(DOMAINS)
  const get = api.useMutation('post', ROUTE, {
    onSuccess: async (answer) => {
      offerUndo(`Podnest gets the certificate of ${domain.host}.`, answer)
      await done()
    },
  })
  const stop = api.useMutation('delete', ROUTE, {
    onSuccess: async (answer) => {
      setStopping(false)
      offerUndo(`Podnest no longer looks after the certificate of ${domain.host}.`, answer)
      await done()
    },
  })
  const star = domain.star_certificate
  if (!star) return null
  const { account, state } = star
  const base = domain.host.replace(/^\*\./, '')
  return (
    <section
      aria-label="Certificate"
      className="flex flex-col items-start gap-3 rounded-md border border-line-strong bg-raised p-4"
    >
      <h3 className="font-medium">Certificate for all names</h3>
      <p className="text-muted">
        {state === 'no_account' &&
          `It needs the DNS account that holds ${base}. Connect it, or add a certificate of your own under Site rules.`}
        {state === 'possible' &&
          `${account} holds ${base}. ${mayChange ? 'Podnest can' : 'Someone who may change domains can let Podnest'} get the certificate through it and renew it. For each one it adds a TXT record at _acme-challenge.${base}, and removes it after some minutes.`}
        {state === 'working' && `Podnest gets it through ${account}. This takes some minutes.`}
        {state === 'failed' && `Podnest tries again through ${account} by itself.`}
        {state === 'made' &&
          `Podnest got it through ${account} and renews it${star.expires_at ? ` before ${new Date(star.expires_at).toLocaleDateString()}` : ''}.`}
      </p>
      <Problem error={get.error} />
      {mayChange && state === 'no_account' && (
        <Link to="/connections" className={buttonLook('plain')}>
          Connect a DNS account
        </Link>
      )}
      {mayChange && state === 'possible' && (
        <Button disabled={get.isPending} onClick={() => get.mutate({ params })}>
          Get the certificate through {account}
        </Button>
      )}
      {mayChange && ['working', 'failed', 'made'].includes(state) && (
        <Button look="danger-soft" onClick={() => setStopping(true)}>
          Stop using {account}
        </Button>
      )}
      {stopping && (
        <Confirm
          look="danger"
          title={`Throw away the certificate of ${domain.host}?`}
          action="Throw away"
          pending={stop.isPending}
          error={stop.error}
          onConfirm={() => stop.mutate({ params })}
          close={() => setStopping(false)}
        >
          <p>Browsers no longer open these names until there is another certificate.</p>
        </Confirm>
      )}
    </section>
  )
}
