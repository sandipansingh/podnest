import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { api, client } from '../../api/client'
import type { LinkedAccount } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Row } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { closeUndo } from '../../ui/undo'
import { useRefresh } from '../projects/data'
import { openLoginPage } from '../sign-in/leave'
import { List, Named, Section } from '../teams/parts'
import { useAgain } from './again'

/** Google, GitHub and others, and the company login. */
export function LinkedAccounts({ email }: { email: string }) {
  const linked = api.useQuery('get', '/me/linked-accounts')
  return (
    <Section
      title="Other accounts"
      about="Connect an account once. From then on you can sign in with it."
    >
      <Load query={linked}>
        {({ items }) => (
          <>
            {items.length === 0 ? (
              <Empty>You have not connected an account yet.</Empty>
            ) : (
              <List>
                {items.map((account) => (
                  <One key={account.id} account={account} />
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

function One({ account }: { account: LinkedAccount }) {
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
    <Row
      title={
        <Named
          icon={<Tile of={[name.toLowerCase()]} name={name} size="small" />}
          about={!works && 'It does not work any more: switched off or replaced.'}
        >
          {name}
        </Named>
      }
    >
      <Button look="danger-soft" aria-label={`Disconnect ${name}`} onClick={() => setAsking(true)}>
        Disconnect
      </Button>
      {asking && (
        <Confirm
          look="danger"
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
    </Row>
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
