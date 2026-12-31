import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { api, client } from '../../api/client'
import type { LinkedAccount } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { closeUndo } from '../../ui/undo'
import { useRefresh } from '../projects/data'
import { openLoginPage } from '../sign-in/leave'
import { List, Section } from '../teams/parts'
import { useAgain } from './again'

/** Google, GitHub and others, and the company login. */
export function LinkedAccounts({ email }: { email: string }) {
  const linked = api.useQuery('get', '/me/linked-accounts')
  return (
    <Section title="Other accounts">
      <p className="text-muted">
        Connect an account once. From then on you can sign in with it, without your password.
      </p>
      <Load query={linked}>
        {({ items }) => (
          <>
            {items.length === 0 ? (
              <Empty>You have not connected an account yet.</Empty>
            ) : (
              <List>
                {items.map((account) => (
                  <Row key={account.id} account={account} />
                ))}
              </List>
            )}
            <Connect
              email={email}
              has={(name) => items.some((account) => account.works && account.name === name)}
            />
          </>
        )}
      </Load>
    </Section>
  )
}

function Row({ account }: { account: LinkedAccount }) {
  const { id, name, works } = account
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const again = useAgain()
  const params = { path: { id } }
  const remove = useMutation({
    mutationFn: () => again(() => client.DELETE('/me/linked-accounts/{id}', { params })),
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  return (
    <li className="flex flex-wrap items-center gap-2 px-4 py-3">
      <div className="min-w-0 flex-1 basis-48">
        <p className="break-words">{name}</p>
        {!works && (
          <p className="text-muted">
            It does not work any more, because it was switched off or replaced.
          </p>
        )}
      </div>
      <Button look="plain" aria-label={`Disconnect ${name}`} onClick={() => setAsking(true)}>
        Disconnect
      </Button>
      {asking && (
        <Confirm
          title={`Disconnect ${name}?`}
          action="Disconnect account"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate()}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p>You cannot sign in with it any more, until you connect it again.</p>
        </Confirm>
      )}
    </li>
  )
}

function Connect({ email, has }: { email: string; has: (name: string) => boolean }) {
  const providers = api.useQuery('get', '/sign-in/providers')
  const companies = api.useQuery('get', '/sso/find', { params: { query: { email } } })
  const again = useAgain()
  // Both give the address of the login page to go to.
  const go = useMutation({
    mutationFn: async ({ kind, id }: { kind: 'provider' | 'company'; id: string }) => {
      const params = { path: { connection: id } }
      const body = { provider: id }
      const answer = await again(() =>
        kind === 'company'
          ? client.POST('/sso/{connection}/link', { params })
          : client.POST('/me/linked-accounts', { body }),
      )
      return answer.data!
    },
    onSuccess: ({ url }) => openLoginPage(url),
  })
  const all = [
    ...(companies.data ?? []).map((one) => ({ ...one, kind: 'company' as const })),
    ...(providers.data?.items ?? []).map((one) => ({ ...one, kind: 'provider' as const })),
  ]
  // The list only has names, and a company login can be called like a provider.
  const choices = all.filter(
    ({ name }) => !has(name) || all.filter((other) => other.name === name).length > 1,
  )
  return (
    <>
      <Problem error={go.error ?? providers.error ?? companies.error} />
      {choices.length > 0 && (
        <div className="flex flex-wrap gap-2">
          {choices.map(({ kind, id, name }) => (
            <Button
              key={`${kind} ${id}`}
              look="plain"
              disabled={go.isPending}
              onClick={() => go.mutate({ kind, id })}
            >
              Connect {name}
            </Button>
          ))}
        </div>
      )}
    </>
  )
}
