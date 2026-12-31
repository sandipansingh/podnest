import { useQueryClient } from '@tanstack/react-query'
import { Trash2 } from 'lucide-react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { DOMAINS } from './data'
import { type Domain, type DomainDns, dnsStateOf } from './domain'

const ROUTE = '/services/{id}/domains/{item}/records'

type Props = { app: Service; domain: Domain; dns: DomainDns }

/**
 * What a connected DNS account can do for the domain. It shows the exact records first, and
 * creates them only after a click.
 */
export function DnsAccount({
  app,
  domain,
  dns,
  mayChange,
  remove,
}: Props & { mayChange: boolean; remove: () => void }) {
  const queries = useQueryClient()
  const create = api.useMutation('post', ROUTE, {
    onSuccess: async (answer) => {
      offerUndo(`Podnest creates the DNS records of ${domain.host}.`, answer)
      await queries.invalidateQueries(DOMAINS)
    },
  })
  const { word, look } = dnsStateOf(dns.state)
  const working = dns.state === 'working'
  const several = dns.missing.length > 1
  return (
    <section
      aria-label={`DNS account ${dns.account}`}
      className="flex flex-col gap-3 rounded-md border border-line-strong bg-raised p-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="min-w-0 font-medium wrap-anywhere">
          {dns.zone} at {dns.account}
        </h3>
        {word && (
          <Status look={look} announce={`DNS records: ${word}`}>
            {word}
          </Status>
        )}
      </div>
      {dns.problem && <p className="wrap-anywhere text-failed">{dns.problem}</p>}
      {working && (
        <p className="text-muted">
          {dns.problem ? 'Podnest tries again by itself.' : 'This takes some seconds.'}
        </p>
      )}
      {dns.made.length > 0 && (
        <>
          <p className="text-muted">
            Podnest created {dns.made.length > 1 ? 'these records' : 'this record'} here:
          </p>
          <Records all={dns.made} />
        </>
      )}
      {!working && dns.missing.length > 0 && (
        <>
          <p className="text-muted">
            {mayChange
              ? `Podnest can create ${several ? 'these records' : 'this record'} for you. It never changes one that is already there.`
              : `${several ? 'These records are' : 'This record is'} missing. Someone who may change domains can let Podnest create ${several ? 'them' : 'it'}.`}
          </p>
          <Records all={dns.missing} />
        </>
      )}
      <Problem error={create.error} />
      {mayChange && !working && (
        <div className="flex flex-wrap gap-2">
          {dns.missing.length > 0 && (
            <Button
              disabled={create.isPending}
              onClick={() => create.mutate({ params: { path: { id: app.id, item: domain.id } } })}
            >
              Create the {several ? 'records' : 'record'} at {dns.account}
            </Button>
          )}
          {dns.made.length > 0 && (
            <Button look="danger-soft" onClick={remove}>
              <Trash2 size={16} />
              Remove from {dns.account}
            </Button>
          )}
        </div>
      )}
    </section>
  )
}

const Records = ({ all }: { all: string[] }) => (
  <ul className="flex flex-col gap-1">
    {all.map((record) => (
      <li key={record} className="font-mono text-[13px] wrap-anywhere">
        {record}
      </li>
    ))}
  </ul>
)

export function RemoveRecords({ app, domain, dns, close }: Props & { close: () => void }) {
  const queries = useQueryClient()
  const remove = api.useMutation('delete', ROUTE, {
    onSuccess: async () => {
      await queries.invalidateQueries(DOMAINS)
      close()
    },
  })
  const several = dns.made.length > 1
  return (
    <Confirm
      look="danger"
      title={`Remove the DNS ${several ? 'records' : 'record'} of ${domain.host}?`}
      action={several ? 'Remove records' : 'Remove record'}
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: app.id, item: domain.id } } })}
      close={close}
    >
      <p>Podnest deletes only what it created at {dns.account}:</p>
      <Records all={dns.made} />
      <p>Visitors no longer find {domain.host} without another record.</p>
    </Confirm>
  )
}
