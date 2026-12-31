import { useMutation } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import { Button, Problem } from '../../ui'
import { openLoginPage } from '../sign-in/leave'
import { List, Section } from '../teams/parts'
import { useAgain } from './again'

/** Only for people whose email belongs to a company login. */
export function CompanyAccount({ email }: { email: string }) {
  const found = api.useQuery('get', '/sso/find', { params: { query: { email } } })
  const again = useAgain()
  const link = useMutation({
    mutationFn: async (connection: string) => {
      const params = { path: { connection } }
      return (await again(() => client.POST('/sso/{connection}/link', { params }))).data!
    },
    onSuccess: ({ url }) => openLoginPage(url),
  })
  if (!found.data?.length) return null
  return (
    <Section title="Company login">
      <p className="text-muted">
        Connect your company account once. From then on you can sign in with it, also if you are in
        other teams.
      </p>
      <Problem error={link.error} />
      <List>
        {found.data.map(({ id, name }) => (
          <li key={id} className="flex flex-wrap items-center gap-2 px-4 py-3">
            <p className="min-w-0 flex-1 basis-48 break-words">{name}</p>
            <Button
              look="plain"
              aria-label={`Connect ${name}`}
              disabled={link.isPending}
              onClick={() => link.mutate(id)}
            >
              Connect
            </Button>
          </li>
        ))}
      </List>
    </Section>
  )
}
