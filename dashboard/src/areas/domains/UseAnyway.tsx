import { useQueryClient } from '@tanstack/react-query'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { useAskFirst } from '../projects/AskFirst'
import { DOMAINS } from './data'
import type { Domain } from './domain'

/** Only for an Owner of the first team, which is the only one that sees the settings of the install. */
function useMayDecide() {
  const may = useCan()('system.update')
  const settings = api.useQuery('get', '/settings', {}, { enabled: may, retry: false })
  return may && settings.isSuccess
}

type Props = { app: Service; domain: Domain; mayChange: boolean }

/** For a name that only the DNS at home or in a company knows, so that no check can find it. */
export function UseAnyway({ app, domain, mayChange }: Props) {
  const queries = useQueryClient()
  const mayDecide = useMayDecide()
  const { used_anyway: used, host } = domain
  const params = { path: { id: app.id, item: domain.id } }
  const ROUTE = '/services/{id}/domains/{item}/anyway'
  const { ask, pending, error, question } = useAskFirst({
    title: used ? `Check the DNS of ${host} again?` : `Use ${host} without the DNS check?`,
    action: used ? 'Check again' : 'Use it anyway',
    send: async (_: undefined, plan) => {
      const options = { params: { ...params, query: { plan } } }
      const answer = used ? client.DELETE(ROUTE, options) : client.POST(ROUTE, options)
      return (await answer).data
    },
    done: async (answer) => {
      offerUndo(used ? `Podnest checks ${host} again.` : `${host} is used anyway.`, answer)
      await queries.invalidateQueries(DOMAINS)
    },
  })
  if (!used && !mayDecide) return null
  return (
    <section
      aria-label="DNS check"
      className="flex flex-col items-start gap-3 rounded-md border border-line bg-raised p-4"
    >
      <p className="text-muted">
        {used
          ? `An Owner uses ${host} without the DNS check. Only people whose own DNS leads here reach it.`
          : 'Does this name exist only in the DNS of your home or company? Then Podnest cannot find it, and you can use it without the check.'}
      </p>
      <Problem error={error} />
      {mayChange && (
        <Button look="plain" disabled={pending} onClick={() => ask(undefined)}>
          {used ? 'Check the DNS again' : 'Use it anyway'}
        </Button>
      )}
      {question}
    </section>
  )
}
